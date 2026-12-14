//! Pixel-art mascot sprites (Antigravity Swarm Bees, Antigravity Monsters &
//! Claude Code Octopuses) and deterministic per-agent color palettes.
//!
//! Pure data and const pixel grids (zero I/O, zero per-frame allocations for
//! sprite rendering). Activated when observing an Antigravity session with at
//! least one `kind == Some("swarm")` node (Bees for swarm workers, Monsters for
//! regular subagents), a regular Antigravity session with subagents (Monsters),
//! or a Claude Code session with at least one agent/subagent in the tree (Octopuses).

use super::graph::sanitize;
use super::layout::{Snapshot, short_id};
use monitor_domain::{AgentState, AgentView, SessionPlatform};
use ratatui::style::Color;

/// Width of a full pixel-art bee sprite in terminal cells.
pub const SPRITE_WIDTH: usize = 5;
/// Height of a full pixel-art bee sprite in terminal rows (4 pixel rows via half-blocks).
pub const SPRITE_HEIGHT: usize = 2;
/// Width of the compact micro-bee badge used on degraded 3-line cards.
pub const MINI_BEE_WIDTH: usize = 2;

/// A single terminal cell with explicit foreground and optional background RGB
/// colors, emitted for half-block (`▀`/`▄`/`█`) pixel-art sprites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelCell {
    pub x: u16,
    pub y: u16,
    pub fg: Color,
    pub bg: Option<Color>,
}

/// One rendered glyph of a bee sprite (character + optional fg/bg colors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpriteGlyph {
    pub ch: char,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
}

impl SpriteGlyph {
    const BLANK: Self = Self {
        ch: ' ',
        fg: None,
        bg: None,
    };
}

/// Five-shade color palette for a bee (card accent/border + striped body).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeePalette {
    /// Card border, worker label, and log actor accent color.
    pub accent: Color,
    /// Bright face and highlight stripe.
    pub light: Color,
    /// Primary vibrant body stripe.
    pub body: Color,
    /// Deeper lower-body / tail shade.
    pub shade: Color,
    /// Dark stripe, outline, and legs.
    pub stripe: Color,
}

/// Coordinator (Queen Bee) warm royal gold palette.
pub const QUEEN_PALETTE: BeePalette = BeePalette {
    accent: Color::Rgb(0xF5, 0xC5, 0x42),
    light: Color::Rgb(0xFF, 0xF3, 0xA0),
    body: Color::Rgb(0xF5, 0xB8, 0x2E),
    shade: Color::Rgb(0xC9, 0x7A, 0x16),
    stripe: Color::Rgb(0x3B, 0x22, 0x14),
};

/// Claude Lead Octopus warm coral-terracotta/amber palette.
pub const CLAUDE_LEAD_PALETTE: BeePalette = BeePalette {
    accent: Color::Rgb(0xE8, 0x82, 0x5A),
    light: Color::Rgb(0xFF, 0xCC, 0xB3),
    body: Color::Rgb(0xE8, 0x82, 0x5A),
    shade: Color::Rgb(0xC0, 0x56, 0x36),
    stripe: Color::Rgb(0x4D, 0x1D, 0x12),
};

/// Antigravity / Gemini solo-session vibrant sparkle gradient palette
/// (`#ffffff` center -> `#60c5ff` sky cyan -> `#4285f4` electric blue -> `#8b5cf6` violet tips).
pub const GEMINI_PALETTE: BeePalette = BeePalette {
    accent: Color::Rgb(0x60, 0xC5, 0xFF),
    light: Color::Rgb(0xFF, 0xFF, 0xFF),
    body: Color::Rgb(0x60, 0xC5, 0xFF),
    shade: Color::Rgb(0x42, 0x85, 0xF4),
    stripe: Color::Rgb(0x8B, 0x5C, 0xF6),
};

/// Google / Antigravity corner chibi horned blue creature palette:
/// - `light`  = Specular sky blue (#78B9FF)
/// - `body`   = Gemini/Google blue (#4285F4)
/// - `shade`  = Deep cobalt blue (#2A58B5)
/// - `stripe` = Crisp dark navy outline (#162C5C)
pub const GOOGLE_CREATURE_PALETTE: BeePalette = BeePalette {
    accent: Color::Rgb(0x42, 0x85, 0xF4),
    light: Color::Rgb(0x78, 0xB9, 0xFF),
    body: Color::Rgb(0x42, 0x85, 0xF4),
    shade: Color::Rgb(0x2A, 0x58, 0xB5),
    stripe: Color::Rgb(0x16, 0x2C, 0x5C),
};

/// OpenCode Lead Robot & Terminal corner badge vivid emerald palette.
pub const OPENCODE_LEAD_PALETTE: BeePalette = BeePalette {
    accent: Color::Rgb(0x2E, 0xE6, 0x7D),
    light: Color::Rgb(0xA3, 0xF7, 0xC5),
    body: Color::Rgb(0x10, 0xB9, 0x81),
    shade: Color::Rgb(0x04, 0x78, 0x57),
    stripe: Color::Rgb(0x0D, 0x2B, 0x22),
};

/// Codex CLI Lead & Hex-Bloom corner badge crisp electric-cyan palette.
pub const CODEX_LEAD_PALETTE: BeePalette = BeePalette {
    accent: Color::Rgb(0x22, 0xD3, 0xEE),
    light: Color::Rgb(0xA5, 0xF3, 0xFC),
    body: Color::Rgb(0x06, 0xB6, 0xD4),
    shade: Color::Rgb(0x0E, 0x74, 0x90),
    stripe: Color::Rgb(0x08, 0x33, 0x44),
};

/// Warm ivory highlight for the Google chibi creature's two cute horns (`#FFF4D6`).
pub const HORN_IVORY: Color = Color::Rgb(0xFF, 0xF4, 0xD6);

/// Vibrant, high-saturation agent roster palette (electric indigo, vivid teal,
/// vibrant orange, vivid violet, hot pink, emerald green, electric sky, coral red).
pub const WORKER_PALETTES: [BeePalette; 8] = [
    // 0: Electric Indigo / Blue (#5b82ff)
    BeePalette {
        accent: Color::Rgb(0x5B, 0x82, 0xFF),
        light: Color::Rgb(0x99, 0xB5, 0xFF),
        body: Color::Rgb(0x4C, 0x6E, 0xF5),
        shade: Color::Rgb(0x2B, 0x44, 0xB8),
        stripe: Color::Rgb(0x16, 0x20, 0x4A),
    },
    // 1: Vivid Teal / Cyan (#20e3ce)
    BeePalette {
        accent: Color::Rgb(0x20, 0xE3, 0xCE),
        light: Color::Rgb(0x8C, 0xF8, 0xEC),
        body: Color::Rgb(0x14, 0xD9, 0xC4),
        shade: Color::Rgb(0x0B, 0x7A, 0x72),
        stripe: Color::Rgb(0x0E, 0x2C, 0x30),
    },
    // 2: Vibrant Orange (#ff922b)
    BeePalette {
        accent: Color::Rgb(0xFF, 0x92, 0x2B),
        light: Color::Rgb(0xFF, 0xD0, 0x99),
        body: Color::Rgb(0xF7, 0x7F, 0x1E),
        shade: Color::Rgb(0xC4, 0x48, 0x08),
        stripe: Color::Rgb(0x3D, 0x1C, 0x0E),
    },
    // 3: Vivid Purple / Violet (#b469ff)
    BeePalette {
        accent: Color::Rgb(0xB4, 0x69, 0xFF),
        light: Color::Rgb(0xDE, 0xC0, 0xFF),
        body: Color::Rgb(0xA3, 0x4B, 0xFF),
        shade: Color::Rgb(0x68, 0x1E, 0xB0),
        stripe: Color::Rgb(0x28, 0x12, 0x42),
    },
    // 4: Hot Pink / Rose (#ff4d9e)
    BeePalette {
        accent: Color::Rgb(0xFF, 0x4D, 0x9E),
        light: Color::Rgb(0xFF, 0xB3, 0xD6),
        body: Color::Rgb(0xEC, 0x38, 0x8B),
        shade: Color::Rgb(0x9E, 0x14, 0x50),
        stripe: Color::Rgb(0x3D, 0x12, 0x26),
    },
    // 5: Vivid Emerald / Green (#2ee67d)
    BeePalette {
        accent: Color::Rgb(0x2E, 0xE6, 0x7D),
        light: Color::Rgb(0xA3, 0xF7, 0xC5),
        body: Color::Rgb(0x20, 0xD4, 0x6E),
        shade: Color::Rgb(0x06, 0x7A, 0x44),
        stripe: Color::Rgb(0x0F, 0x33, 0x21),
    },
    // 6: Electric Sky / Azure (#33b5ff)
    BeePalette {
        accent: Color::Rgb(0x33, 0xB5, 0xFF),
        light: Color::Rgb(0xA8, 0xE1, 0xFF),
        body: Color::Rgb(0x1F, 0xA6, 0xF8),
        shade: Color::Rgb(0x02, 0x66, 0xA8),
        stripe: Color::Rgb(0x0E, 0x27, 0x3D),
    },
    // 7: Vivid Coral / Red (#ff5a5f)
    BeePalette {
        accent: Color::Rgb(0xFF, 0x5A, 0x5F),
        light: Color::Rgb(0xFF, 0xB8, 0xBA),
        body: Color::Rgb(0xF4, 0x43, 0x4A),
        shade: Color::Rgb(0xB5, 0x1A, 0x20),
        stripe: Color::Rgb(0x3D, 0x14, 0x16),
    },
];

/// Bright working indicator green (`● working`), matching the Swarm board.
pub const WORKING_GREEN: Color = Color::Rgb(0x68, 0xD3, 0x91);
/// Muted gray for sleeping `z` mark and `○ waiting` indicator.
pub const SLEEP_MUTED: Color = Color::Rgb(0x94, 0xA3, 0xB8);
/// Muted rose/red for `× stopped` indicator.
pub const STOPPED_COLOR: Color = Color::Rgb(0xC4, 0x6E, 0x6E);
/// Bright gold for the coordinator's crown badge (`♛`) and pixel crown tips.
pub const CROWN_BRIGHT: Color = Color::Rgb(0xFF, 0xE0, 0x66);
/// Warm gold for the pixel crown base.
const CROWN_DARK: Color = Color::Rgb(0xD9, 0x9B, 0x18);
/// Translucent icy-white wing highlight.
const WING_LIGHT: Color = Color::Rgb(0xE2, 0xEE, 0xFF);
/// Soft slate-sky wing shading.
const WING_SHADE: Color = Color::Rgb(0x94, 0xAE, 0xD2);
/// Desaturated wing highlight for stopped/unknown bees.
const WING_MUTED_LIGHT: Color = Color::Rgb(0x88, 0x92, 0xA0);
/// Desaturated wing shading for stopped/unknown bees.
const WING_MUTED_SHADE: Color = Color::Rgb(0x55, 0x5E, 0x6B);
/// Deep dark pixel for the bee's eye.
const EYE_DARK: Color = Color::Rgb(0x14, 0x12, 0x1A);

/// Mascot theme active for the current session's unified tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotKind {
    Bee,
    Octopus,
    Robot,
    Codex,
}

/// Platform-specific root icon for sessions that do not activate a full
/// multi-agent mascot tree (Antigravity/Gemini without swarm workers,
/// Claude Code solo session, OpenCode solo session, or Codex CLI solo session).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoloRootIcon {
    Gemini,
    Claude,
    OpenCode,
    Codex,
}

/// Shared contract: selects the active mascot tree for `snapshot`:
/// - Antigravity session with at least one `kind == Some("swarm")` node -> `Bee`
/// - Claude Code session with at least one agent/subagent in the tree -> `Octopus`
/// - OpenCode session with at least one subagent in the tree -> `Robot`
/// - Codex CLI session with at least one subagent in the tree -> `Codex`
/// - Otherwise `None` (standard single `main session` view).
pub fn active_mascot(snapshot: &Snapshot) -> Option<MascotKind> {
    match snapshot.session.platform {
        Some(SessionPlatform::Antigravity) if snapshot.tree.agents().any(is_swarm_worker) => {
            Some(MascotKind::Bee)
        }
        Some(SessionPlatform::ClaudeCode) if !snapshot.tree.is_empty() => Some(MascotKind::Octopus),
        Some(SessionPlatform::OpenCode) if !snapshot.tree.is_empty() => Some(MascotKind::Robot),
        Some(SessionPlatform::Codex) if !snapshot.tree.is_empty() => Some(MascotKind::Codex),
        _ => None,
    }
}

/// Selects the solo-session root icon when [`active_mascot`] is `None`:
/// - Antigravity without swarm workers -> `Gemini`
/// - Claude Code with empty tree -> `Claude`
/// - OpenCode with empty tree -> `OpenCode`
/// - Codex CLI with empty tree -> `Codex`
/// - Unknown platform (`None`) -> `None`
pub fn solo_root_icon(snapshot: &Snapshot) -> Option<SoloRootIcon> {
    if active_mascot(snapshot).is_some() {
        return None;
    }
    match snapshot.session.platform {
        Some(SessionPlatform::Antigravity) => Some(SoloRootIcon::Gemini),
        Some(SessionPlatform::ClaudeCode) => Some(SoloRootIcon::Claude),
        Some(SessionPlatform::OpenCode) => Some(SoloRootIcon::OpenCode),
        Some(SessionPlatform::Codex) => Some(SoloRootIcon::Codex),
        None => None,
    }
}

/// Shared contract: Antigravity Swarm visuals activate ONLY when observing an
/// Antigravity session that contains at least one swarm worker node.
pub fn is_swarm_session(snapshot: &Snapshot) -> bool {
    active_mascot(snapshot) == Some(MascotKind::Bee)
}

/// Identifies a swarm worker node (`meta.kind == Some("swarm")`).
pub fn is_swarm_worker(agent: &AgentView) -> bool {
    agent.kind.as_deref() == Some("swarm")
}

/// Roster label of a swarm worker: sanitized `description`, falling back to
/// the short agent id when missing or blank.
pub fn worker_label(agent: &AgentView) -> String {
    agent
        .description
        .as_deref()
        .map(|d| sanitize(d).trim().to_owned())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| short_id(agent.id.as_str()))
}

/// Display title of a Claude Code subagent in Octopus mode: sanitized `kind`,
/// falling back to `description`, then short agent id when missing or blank.
pub fn octopus_label(agent: &AgentView) -> String {
    [agent.kind.as_deref(), agent.description.as_deref()]
        .into_iter()
        .flatten()
        .map(|s| sanitize(s).trim().to_owned())
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| short_id(agent.id.as_str()))
}

/// Deterministic palette lookup key for a Claude Code subagent.
pub fn octopus_palette_key(agent: &AgentView) -> &str {
    agent.id.as_str()
}

/// Deterministic vibrant palette for a Claude Code subagent.
pub fn octopus_palette(agent: &AgentView) -> BeePalette {
    worker_palette(octopus_palette_key(agent))
}

/// Effective palette for a Claude Code subagent given its lifecycle state.
pub fn effective_octopus_palette(agent: &AgentView) -> BeePalette {
    effective_worker_palette(octopus_palette_key(agent), agent.state)
}

/// Deterministic palette lookup key for an Antigravity regular subagent (Monster).
pub fn monster_palette_key(agent: &AgentView) -> &str {
    agent.id.as_str()
}

/// Deterministic vibrant palette for an Antigravity regular subagent (Monster).
pub fn monster_palette(agent: &AgentView) -> BeePalette {
    worker_palette(monster_palette_key(agent))
}

/// Effective palette for an Antigravity regular subagent (Monster) given its lifecycle state.
pub fn effective_monster_palette(agent: &AgentView) -> BeePalette {
    effective_worker_palette(monster_palette_key(agent), agent.state)
}

/// Deterministic palette lookup key for an OpenCode subagent (Robot).
pub fn robot_palette_key(agent: &AgentView) -> &str {
    agent.id.as_str()
}

/// Deterministic vibrant palette for an OpenCode subagent (Robot).
pub fn robot_palette(agent: &AgentView) -> BeePalette {
    worker_palette(robot_palette_key(agent))
}

/// Effective palette for an OpenCode subagent (Robot) given its lifecycle state.
pub fn effective_robot_palette(agent: &AgentView) -> BeePalette {
    effective_worker_palette(robot_palette_key(agent), agent.state)
}

/// Deterministic palette index for a worker roster name (FNV-1a 64-bit).
pub fn worker_palette_index(name: &str) -> usize {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for b in name.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(PRIME);
    }
    (hash as usize) % WORKER_PALETTES.len()
}

/// Deterministic vibrant palette for a worker roster name.
pub fn worker_palette(name: &str) -> BeePalette {
    WORKER_PALETTES[worker_palette_index(name)]
}

/// Effective palette for a worker given its lifecycle state:
/// - `Running` / `Completed` (waiting): vibrant worker color
/// - `Interrupted` (killed/stopped): heavily dimmed & desaturated
/// - `Unknown`: softly muted
pub fn effective_worker_palette(name: &str, state: AgentState) -> BeePalette {
    let base = worker_palette(name);
    match state {
        AgentState::Running | AgentState::Completed => base,
        AgentState::Interrupted => desaturate_palette(base, 25, 55),
        AgentState::Unknown => desaturate_palette(base, 50, 75),
    }
}

const fn mix_channel(ch: u8, luma: u16, sat_pct: u16, bright_pct: u16) -> u8 {
    let desat = (ch as u16 * sat_pct + luma * (100 - sat_pct)) / 100;
    ((desat * bright_pct) / 100) as u8
}

/// Blends an RGB color toward grayscale (`sat_pct`% original saturation) and
/// scales brightness (`bright_pct`%).
const fn desaturate_color(color: Color, sat_pct: u16, bright_pct: u16) -> Color {
    match color {
        Color::Rgb(r, g, b) => {
            let luma = (77 * r as u16 + 150 * g as u16 + 29 * b as u16) / 256;
            Color::Rgb(
                mix_channel(r, luma, sat_pct, bright_pct),
                mix_channel(g, luma, sat_pct, bright_pct),
                mix_channel(b, luma, sat_pct, bright_pct),
            )
        }
        other => other,
    }
}

const fn desaturate_palette(p: BeePalette, sat_pct: u16, bright_pct: u16) -> BeePalette {
    BeePalette {
        accent: desaturate_color(p.accent, sat_pct, bright_pct),
        light: desaturate_color(p.light, sat_pct, bright_pct),
        body: desaturate_color(p.body, sat_pct, bright_pct),
        shade: desaturate_color(p.shade, sat_pct, bright_pct),
        stripe: desaturate_color(p.stripe, sat_pct, bright_pct),
    }
}

/// Semantic pixel role inside the const 6x7 bee grids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pixel {
    Empty,
    Light,
    Body,
    Shade,
    Stripe,
    Eye,
    WingLight,
    WingShade,
    CrownBright,
    CrownDark,
    Horn,
}

type PixelGrid = [[Pixel; SPRITE_WIDTH]; SPRITE_HEIGHT * 2];

// Shorthand aliases so the const pixel grids read visually like pixel art.
use Pixel::{
    Body as B, CrownBright as C, CrownDark as K, Empty as O, Eye as E, Horn as H, Light as L,
    Shade as D, Stripe as S, WingLight as W, WingShade as V,
};

/// Queen Bee (wings up / frame 0): 3-prong gold crown + flapping wing + striped body.
const QUEEN_UP: PixelGrid = [
    [C, O, C, W, V],
    [K, C, K, W, S],
    [L, E, B, S, B],
    [O, D, S, D, O],
];

/// Queen Bee (wings mid / frame 1 or idle): steady crown + gently lowered wing.
const QUEEN_MID: PixelGrid = [
    [C, O, C, O, W],
    [K, C, K, W, V],
    [L, E, B, S, B],
    [O, D, S, D, O],
];

/// Awake worker bee (wings high / frame 0).
const WORKER_UP: PixelGrid = [
    [O, O, W, V, O],
    [L, L, W, W, S],
    [L, E, B, S, B],
    [O, D, S, D, O],
];

/// Awake worker bee (wings fluttered / frame 1).
const WORKER_FLUTTER: PixelGrid = [
    [O, O, O, W, V],
    [L, L, B, W, S],
    [L, E, B, S, B],
    [O, D, S, D, O],
];

/// Sleeping / waiting worker bee (tucked wing + closed eye; `z` drawn at cell (0, 0)).
const WORKER_SLEEP: PixelGrid = [
    [O, O, O, V, O],
    [O, L, B, W, S],
    [L, S, B, S, B],
    [O, D, S, D, O],
];

/// Stopped / unknown worker bee (folded wing, no `z`).
const WORKER_STOPPED: PixelGrid = [
    [O, O, O, V, O],
    [L, B, B, W, S],
    [L, E, B, S, B],
    [O, D, S, D, O],
];

/// Lead Octopus (busy, tentacles pose 0): 3-prong gold crown + dome + eyes + waving tentacles.
const OCTOPUS_LEAD_0: PixelGrid = [
    [O, C, K, C, O],
    [S, L, B, B, S],
    [S, E, B, E, S],
    [B, O, D, O, B],
];

/// Lead Octopus (busy, tentacles pose 1): 3-prong gold crown + shifted waving tentacles.
const OCTOPUS_LEAD_1: PixelGrid = [
    [O, C, K, C, O],
    [S, L, B, B, S],
    [S, E, B, E, S],
    [O, B, O, D, O],
];

/// Lead Octopus (idle / sleeping: closed eyes, tucked tentacles; `z` at cell (0, 0)).
const OCTOPUS_LEAD_SLEEP: PixelGrid = [
    [O, C, K, C, O],
    [O, L, B, B, S],
    [S, S, B, S, S],
    [B, D, B, D, B],
];

/// Awake agent Octopus (tentacles pose 0).
const OCTOPUS_AGENT_0: PixelGrid = [
    [O, L, L, B, O],
    [S, L, B, B, S],
    [S, E, B, E, S],
    [B, O, D, O, B],
];

/// Awake agent Octopus (tentacles pose 1).
const OCTOPUS_AGENT_1: PixelGrid = [
    [O, L, L, B, O],
    [S, L, B, B, S],
    [S, E, B, E, S],
    [O, B, O, D, O],
];

/// Sleeping / waiting agent Octopus (`z` drawn at cell (0, 0)).
const OCTOPUS_AGENT_SLEEP: PixelGrid = [
    [O, L, L, B, O],
    [O, S, B, B, S],
    [S, S, B, S, S],
    [B, D, B, D, B],
];

/// Stopped / unknown agent Octopus (no `z`, tucked tentacles).
const OCTOPUS_AGENT_STOPPED: PixelGrid = [
    [O, L, B, B, O],
    [S, B, B, B, S],
    [S, E, B, E, S],
    [D, O, D, O, D],
];

/// Awake regular Antigravity Monster (spiky-eared fanged pixel monster, pose 0).
const MONSTER_AGENT_0: PixelGrid = [
    [L, O, L, O, B],
    [S, E, B, E, S],
    [B, L, H, L, B],
    [O, D, O, D, O],
];

/// Awake regular Antigravity Monster (arms raised / happy hop, pose 1).
const MONSTER_AGENT_1: PixelGrid = [
    [L, O, B, O, B],
    [L, E, B, E, B],
    [S, L, H, L, S],
    [D, O, O, O, D],
];

/// Sleeping / waiting Antigravity Monster (`z` drawn at cell (0, 0)).
const MONSTER_AGENT_SLEEP: PixelGrid = [
    [O, O, L, O, B],
    [O, S, B, S, S],
    [S, L, B, L, S],
    [O, D, O, D, O],
];

/// Stopped / unknown Antigravity Monster (no `z`, resting stance).
const MONSTER_AGENT_STOPPED: PixelGrid = [
    [L, O, L, O, B],
    [S, E, B, E, S],
    [S, D, B, D, S],
    [O, S, O, S, O],
];

/// OpenCode Lead Robot (crowned, busy pose 0).
const ROBOT_LEAD_0: PixelGrid = [
    [O, C, K, C, O],
    [S, L, E, L, S],
    [B, S, B, S, B],
    [O, D, O, D, O],
];

/// OpenCode Lead Robot (crowned, busy pose 1 — arms raised).
const ROBOT_LEAD_1: PixelGrid = [
    [O, C, K, C, O],
    [B, L, E, L, B],
    [S, B, L, B, S],
    [D, O, O, O, D],
];

/// OpenCode Lead Robot (crowned, idle/sleeping; `z` at cell (0, 0)).
const ROBOT_LEAD_SLEEP: PixelGrid = [
    [O, C, K, C, O],
    [O, S, E, S, S],
    [S, B, D, B, S],
    [O, D, O, D, O],
];

/// OpenCode Agent Robot (antenna + glowing visor eyes, pose 0).
const ROBOT_AGENT_0: PixelGrid = [
    [O, O, L, O, O],
    [S, L, E, L, S],
    [B, S, B, S, B],
    [O, D, O, D, O],
];

/// OpenCode Agent Robot (antenna + arms raised / hop, pose 1).
const ROBOT_AGENT_1: PixelGrid = [
    [O, O, H, O, O],
    [B, L, E, L, B],
    [S, B, L, B, S],
    [D, O, O, O, D],
];

/// OpenCode Agent Robot (sleeping; `z` at cell (0, 0)).
const ROBOT_AGENT_SLEEP: PixelGrid = [
    [O, O, L, O, O],
    [O, S, E, S, S],
    [S, B, D, B, S],
    [O, D, O, D, O],
];

/// OpenCode Agent Robot (stopped / unknown, no `z`).
const ROBOT_AGENT_STOPPED: PixelGrid = [
    [O, O, S, O, O],
    [S, B, E, B, S],
    [S, D, S, D, S],
    [O, S, O, S, O],
];

/// Which bee variant to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeeKind {
    Queen { busy: bool, tick: u64 },
    Worker { state: AgentState, tick: u64 },
}

/// Which octopus variant to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OctopusKind {
    Lead { busy: bool, tick: u64 },
    Agent { state: AgentState, tick: u64 },
}

/// Which regular Antigravity monster (chibi horned creature) variant to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonsterKind {
    Agent { state: AgentState, tick: u64 },
}

/// Which OpenCode robot variant to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RobotKind {
    Lead { busy: bool, tick: u64 },
    Agent { state: AgentState, tick: u64 },
}

const fn resolve_pixel(pixel: Pixel, palette: BeePalette, muted_wing: bool) -> Option<Color> {
    match pixel {
        Pixel::Empty => None,
        Pixel::Light => Some(palette.light),
        Pixel::Body => Some(palette.body),
        Pixel::Shade => Some(palette.shade),
        Pixel::Stripe => Some(palette.stripe),
        Pixel::Eye => Some(EYE_DARK),
        Pixel::WingLight => Some(if muted_wing {
            WING_MUTED_LIGHT
        } else {
            WING_LIGHT
        }),
        Pixel::WingShade => Some(if muted_wing {
            WING_MUTED_SHADE
        } else {
            WING_SHADE
        }),
        Pixel::CrownBright => Some(CROWN_BRIGHT),
        Pixel::CrownDark => Some(CROWN_DARK),
        Pixel::Horn => Some(HORN_IVORY),
    }
}

/// Combines a vertical pair of pixels `(top, bottom)` into a single half-block
/// terminal glyph (`▀`, `▄`, `█`, or space) with exact fg/bg colors.
const fn half_block(top: Option<Color>, bottom: Option<Color>) -> SpriteGlyph {
    match (top, bottom) {
        (None, None) => SpriteGlyph::BLANK,
        (Some(t), None) => SpriteGlyph {
            ch: '▀',
            fg: Some(t),
            bg: None,
        },
        (None, Some(b)) => SpriteGlyph {
            ch: '▄',
            fg: Some(b),
            bg: None,
        },
        (Some(t), Some(b)) => {
            if color_eq(t, b) {
                SpriteGlyph {
                    ch: '█',
                    fg: Some(t),
                    bg: None,
                }
            } else {
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(t),
                    bg: Some(b),
                }
            }
        }
    }
}

const fn color_eq(a: Color, b: Color) -> bool {
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => r1 == r2 && g1 == g2 && b1 == b2,
        _ => false,
    }
}

/// Renders a full 5x2 half-block pixel-art bee sprite onto a stack-allocated
/// matrix (zero heap allocations).
pub fn render_bee(
    kind: BeeKind,
    palette: BeePalette,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let (grid, muted_wing, sleeping) = match kind {
        BeeKind::Queen { busy, tick } => {
            let g = if busy && tick % 2 == 0 {
                &QUEEN_UP
            } else {
                &QUEEN_MID
            };
            (g, false, false)
        }
        BeeKind::Worker { state, tick } => match state {
            AgentState::Running => {
                let g = if tick % 2 == 0 {
                    &WORKER_UP
                } else {
                    &WORKER_FLUTTER
                };
                (g, false, false)
            }
            AgentState::Completed => (&WORKER_SLEEP, false, true),
            AgentState::Interrupted | AgentState::Unknown => (&WORKER_STOPPED, true, false),
        },
    };

    let mut out = [[SpriteGlyph::BLANK; SPRITE_WIDTH]; SPRITE_HEIGHT];
    let mut row = 0;
    while row < SPRITE_HEIGHT {
        let mut col = 0;
        while col < SPRITE_WIDTH {
            let top = resolve_pixel(grid[row * 2][col], palette, muted_wing);
            let bottom = resolve_pixel(grid[row * 2 + 1][col], palette, muted_wing);
            out[row][col] = half_block(top, bottom);
            col += 1;
        }
        row += 1;
    }

    if sleeping {
        // Floating `z` sleeping mark above the bee's head (top-left cell).
        out[0][0] = SpriteGlyph {
            ch: 'z',
            fg: Some(SLEEP_MUTED),
            bg: None,
        };
    }

    out
}

fn render_pixel_grid(
    grid: &PixelGrid,
    palette: BeePalette,
    muted_wing: bool,
    sleeping: bool,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let mut out = [[SpriteGlyph::BLANK; SPRITE_WIDTH]; SPRITE_HEIGHT];
    let mut row = 0;
    while row < SPRITE_HEIGHT {
        let mut col = 0;
        while col < SPRITE_WIDTH {
            let top = resolve_pixel(grid[row * 2][col], palette, muted_wing);
            let bottom = resolve_pixel(grid[row * 2 + 1][col], palette, muted_wing);
            out[row][col] = half_block(top, bottom);
            col += 1;
        }
        row += 1;
    }

    if sleeping {
        // Floating `z` sleeping mark above the head (top-left cell).
        out[0][0] = SpriteGlyph {
            ch: 'z',
            fg: Some(SLEEP_MUTED),
            bg: None,
        };
    }

    out
}

/// Renders a full 5x2 half-block pixel-art octopus sprite onto a stack-allocated
/// matrix (zero heap allocations).
pub fn render_octopus(
    kind: OctopusKind,
    palette: BeePalette,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let (grid, sleeping) = match kind {
        OctopusKind::Lead { busy, tick } => {
            if busy {
                let g = if tick % 2 == 0 {
                    &OCTOPUS_LEAD_0
                } else {
                    &OCTOPUS_LEAD_1
                };
                (g, false)
            } else {
                (&OCTOPUS_LEAD_SLEEP, true)
            }
        }
        OctopusKind::Agent { state, tick } => match state {
            AgentState::Running => {
                let g = if tick % 2 == 0 {
                    &OCTOPUS_AGENT_0
                } else {
                    &OCTOPUS_AGENT_1
                };
                (g, false)
            }
            AgentState::Completed => (&OCTOPUS_AGENT_SLEEP, true),
            AgentState::Interrupted | AgentState::Unknown => (&OCTOPUS_AGENT_STOPPED, false),
        },
    };
    render_pixel_grid(grid, palette, false, sleeping)
}

/// Compact 2-cell half-block micro-octopus for degraded 3-line cards.
pub fn render_mini_octopus(
    kind: OctopusKind,
    palette: BeePalette,
) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    match kind {
        OctopusKind::Lead { .. } => [
            SpriteGlyph {
                ch: '▀',
                fg: Some(CROWN_BRIGHT),
                bg: Some(palette.body),
            },
            SpriteGlyph {
                ch: '▀',
                fg: Some(CROWN_BRIGHT),
                bg: Some(palette.shade),
            },
        ],
        OctopusKind::Agent { state, tick } => match state {
            AgentState::Running => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.light),
                    bg: Some(palette.body),
                },
                SpriteGlyph {
                    ch: if tick % 2 == 0 { '▄' } else { '▀' },
                    fg: Some(palette.shade),
                    bg: Some(palette.body),
                },
            ],
            AgentState::Completed => [
                SpriteGlyph {
                    ch: 'z',
                    fg: Some(SLEEP_MUTED),
                    bg: None,
                },
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(palette.shade),
                },
            ],
            AgentState::Interrupted | AgentState::Unknown => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(palette.stripe),
                },
                SpriteGlyph {
                    ch: '▄',
                    fg: Some(palette.stripe),
                    bg: None,
                },
            ],
        },
    }
}

/// Renders a full 5x2 half-block pixel-art monster (chibi horned creature)
/// sprite onto a stack-allocated matrix (zero heap allocations).
pub fn render_monster(
    kind: MonsterKind,
    palette: BeePalette,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let (grid, sleeping) = match kind {
        MonsterKind::Agent { state, tick } => match state {
            AgentState::Running => {
                let g = if tick % 2 == 0 {
                    &MONSTER_AGENT_0
                } else {
                    &MONSTER_AGENT_1
                };
                (g, false)
            }
            AgentState::Completed => (&MONSTER_AGENT_SLEEP, true),
            AgentState::Interrupted | AgentState::Unknown => (&MONSTER_AGENT_STOPPED, false),
        },
    };
    render_pixel_grid(grid, palette, false, sleeping)
}

/// Compact 2-cell half-block micro-monster for degraded 3-line cards and 1-row marks.
pub fn render_mini_monster(
    kind: MonsterKind,
    palette: BeePalette,
) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    match kind {
        MonsterKind::Agent { state, tick } => match state {
            AgentState::Running => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.light),
                    bg: Some(if tick % 2 == 0 {
                        palette.body
                    } else {
                        palette.shade
                    }),
                },
                SpriteGlyph {
                    ch: if tick % 2 == 0 { '▄' } else { '▀' },
                    fg: Some(HORN_IVORY),
                    bg: Some(palette.body),
                },
            ],
            AgentState::Completed => [
                SpriteGlyph {
                    ch: 'z',
                    fg: Some(SLEEP_MUTED),
                    bg: None,
                },
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.light),
                    bg: Some(palette.body),
                },
            ],
            AgentState::Interrupted | AgentState::Unknown => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(palette.stripe),
                },
                SpriteGlyph {
                    ch: '▄',
                    fg: Some(palette.stripe),
                    bg: None,
                },
            ],
        },
    }
}

/// Renders a full 5x2 half-block pixel-art robot sprite onto a stack-allocated
/// matrix (zero heap allocations).
pub fn render_robot(
    kind: RobotKind,
    palette: BeePalette,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let (grid, sleeping) = match kind {
        RobotKind::Lead { busy, tick } => {
            if busy {
                let g = if tick % 2 == 0 {
                    &ROBOT_LEAD_0
                } else {
                    &ROBOT_LEAD_1
                };
                (g, false)
            } else {
                (&ROBOT_LEAD_SLEEP, true)
            }
        }
        RobotKind::Agent { state, tick } => match state {
            AgentState::Running => {
                let g = if tick % 2 == 0 {
                    &ROBOT_AGENT_0
                } else {
                    &ROBOT_AGENT_1
                };
                (g, false)
            }
            AgentState::Completed => (&ROBOT_AGENT_SLEEP, true),
            AgentState::Interrupted | AgentState::Unknown => (&ROBOT_AGENT_STOPPED, false),
        },
    };
    render_pixel_grid(grid, palette, false, sleeping)
}

/// Compact 2-cell half-block micro-robot for degraded 3-line cards and 1-row marks.
pub fn render_mini_robot(kind: RobotKind, palette: BeePalette) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    match kind {
        RobotKind::Lead { .. } => [
            SpriteGlyph {
                ch: '▀',
                fg: Some(CROWN_BRIGHT),
                bg: Some(palette.body),
            },
            SpriteGlyph {
                ch: '▀',
                fg: Some(CROWN_BRIGHT),
                bg: Some(palette.shade),
            },
        ],
        RobotKind::Agent { state, tick } => match state {
            AgentState::Running => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.light),
                    bg: Some(EYE_DARK),
                },
                SpriteGlyph {
                    ch: if tick % 2 == 0 { '▀' } else { '▄' },
                    fg: Some(palette.light),
                    bg: Some(palette.body),
                },
            ],
            AgentState::Completed => [
                SpriteGlyph {
                    ch: 'z',
                    fg: Some(SLEEP_MUTED),
                    bg: None,
                },
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(EYE_DARK),
                },
            ],
            AgentState::Interrupted | AgentState::Unknown => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(palette.stripe),
                },
                SpriteGlyph {
                    ch: '▄',
                    fg: Some(palette.stripe),
                    bg: None,
                },
            ],
        },
    }
}

/// Compact 2-cell half-block micro-bee for degraded 3-line cards.
pub fn render_mini_bee(kind: BeeKind, palette: BeePalette) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    match kind {
        BeeKind::Queen { .. } => [
            SpriteGlyph {
                ch: '▀',
                fg: Some(CROWN_BRIGHT),
                bg: Some(palette.body),
            },
            SpriteGlyph {
                ch: '▀',
                fg: Some(WING_LIGHT),
                bg: Some(palette.stripe),
            },
        ],
        BeeKind::Worker { state, tick } => match state {
            AgentState::Running => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.light),
                    bg: Some(palette.body),
                },
                SpriteGlyph {
                    ch: if tick % 2 == 0 { '▀' } else { '▄' },
                    fg: Some(WING_LIGHT),
                    bg: Some(palette.stripe),
                },
            ],
            AgentState::Completed => [
                SpriteGlyph {
                    ch: 'z',
                    fg: Some(SLEEP_MUTED),
                    bg: None,
                },
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(palette.stripe),
                },
            ],
            AgentState::Interrupted | AgentState::Unknown => [
                SpriteGlyph {
                    ch: '▀',
                    fg: Some(palette.body),
                    bg: Some(palette.stripe),
                },
                SpriteGlyph {
                    ch: '▄',
                    fg: Some(palette.stripe),
                    bg: None,
                },
            ],
        },
    }
}

const GEMINI_SPARKLE_0: PixelGrid = [
    [
        Pixel::Light,
        Pixel::Empty,
        Pixel::Stripe,
        Pixel::Empty,
        Pixel::Empty,
    ],
    [
        Pixel::Shade,
        Pixel::Body,
        Pixel::Light,
        Pixel::Body,
        Pixel::Shade,
    ],
    [
        Pixel::Empty,
        Pixel::Shade,
        Pixel::Body,
        Pixel::Shade,
        Pixel::Light,
    ],
    [
        Pixel::Empty,
        Pixel::Empty,
        Pixel::Stripe,
        Pixel::Empty,
        Pixel::Empty,
    ],
];

const GEMINI_SPARKLE_1: PixelGrid = [
    [
        Pixel::Empty,
        Pixel::Empty,
        Pixel::Shade,
        Pixel::Empty,
        Pixel::Light,
    ],
    [
        Pixel::Body,
        Pixel::Light,
        Pixel::Light,
        Pixel::Light,
        Pixel::Body,
    ],
    [
        Pixel::Light,
        Pixel::Shade,
        Pixel::Body,
        Pixel::Shade,
        Pixel::Empty,
    ],
    [
        Pixel::Empty,
        Pixel::Empty,
        Pixel::Shade,
        Pixel::Empty,
        Pixel::Empty,
    ],
];

const GEMINI_SPARKLE_IDLE: PixelGrid = [
    [
        Pixel::Empty,
        Pixel::Empty,
        Pixel::Stripe,
        Pixel::Empty,
        Pixel::Empty,
    ],
    [
        Pixel::Stripe,
        Pixel::Shade,
        Pixel::Body,
        Pixel::Shade,
        Pixel::Stripe,
    ],
    [
        Pixel::Empty,
        Pixel::Stripe,
        Pixel::Shade,
        Pixel::Stripe,
        Pixel::Empty,
    ],
    [
        Pixel::Empty,
        Pixel::Empty,
        Pixel::Stripe,
        Pixel::Empty,
        Pixel::Empty,
    ],
];

/// Renders a full 5x2 half-block Gemini 4-point sparkle (`✦`) sprite.
pub fn render_gemini_logo(busy: bool, tick: u64) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let grid = if !busy {
        &GEMINI_SPARKLE_IDLE
    } else if tick % 2 == 0 {
        &GEMINI_SPARKLE_0
    } else {
        &GEMINI_SPARKLE_1
    };
    render_pixel_grid(grid, GEMINI_PALETTE, false, false)
}

/// 5x4 half-block grids for the compact Chibi Claude Octopus (C-B) corner logo.
const CHIBI_OCTOPUS_0: PixelGrid = [
    [O, L, L, B, O],
    [S, E, B, E, S],
    [S, B, B, B, S],
    [B, O, D, O, B],
];

const CHIBI_OCTOPUS_1: PixelGrid = [
    [O, L, L, B, O],
    [S, E, B, E, S],
    [S, B, B, B, S],
    [O, B, O, D, O],
];

/// Sleeping Chibi Octopus corner logo (closed serene eyes, tucked stubby tentacles, no baked-in `z`).
const CHIBI_OCTOPUS_IDLE: PixelGrid = [
    [O, L, L, B, O],
    [S, S, B, S, S],
    [S, B, B, B, S],
    [O, D, B, D, O],
];

/// Renders the 5x2 half-block Chibi Claude Octopus (C-B) corner logo in
/// [`CLAUDE_LEAD_PALETTE`]. When `busy` is false, renders the serene sleeping pose
/// **without** a baked-in static `z` so the animated `z..` beside it is never duplicated.
pub fn render_claude_corner_logo(
    busy: bool,
    tick: u64,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let grid = if !busy {
        &CHIBI_OCTOPUS_IDLE
    } else if tick % 2 == 0 {
        &CHIBI_OCTOPUS_0
    } else {
        &CHIBI_OCTOPUS_1
    };
    render_pixel_grid(grid, CLAUDE_LEAD_PALETTE, false, false)
}

/// 5x4 half-block grids for the compact Google/Antigravity Chibi blue horned creature corner logo.
const CHIBI_GOOGLE_0: PixelGrid = [
    [H, L, L, B, H],
    [S, E, B, E, S],
    [S, B, B, B, S],
    [O, D, O, D, O],
];

const CHIBI_GOOGLE_1: PixelGrid = [
    [H, L, L, B, H],
    [S, E, L, E, S],
    [S, B, B, B, S],
    [D, O, O, O, D],
];

/// Sleeping Google chibi blue horned creature (closed serene eyes, resting paws, no baked-in `z`).
const CHIBI_GOOGLE_IDLE: PixelGrid = [
    [H, L, L, B, H],
    [S, S, B, S, S],
    [S, B, B, B, S],
    [O, D, O, D, O],
];

/// Renders the 5x2 half-block Google/Antigravity chibi blue horned creature corner logo
/// in [`GOOGLE_CREATURE_PALETTE`] with ivory horns ([`HORN_IVORY`]).
pub fn render_google_corner_logo(
    busy: bool,
    tick: u64,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let grid = if !busy {
        &CHIBI_GOOGLE_IDLE
    } else if tick % 2 == 0 {
        &CHIBI_GOOGLE_0
    } else {
        &CHIBI_GOOGLE_1
    };
    render_pixel_grid(grid, GOOGLE_CREATURE_PALETTE, false, false)
}

/// 5x4 half-block grids for the OpenCode retro terminal (`>_`) corner badge
/// (visually distinct from the pixel Robot card mascot).
const CORNER_OPENCODE_0: PixelGrid = [
    [S, B, B, B, S],
    [S, L, E, E, S],
    [S, E, E, L, S],
    [O, D, B, D, O],
];

const CORNER_OPENCODE_1: PixelGrid = [
    [S, B, B, B, S],
    [S, L, E, E, S],
    [S, E, L, H, S],
    [O, D, B, D, O],
];

const CORNER_OPENCODE_IDLE: PixelGrid = [
    [S, D, D, D, S],
    [S, B, E, E, S],
    [S, E, E, E, S],
    [O, S, D, S, O],
];

/// Renders the 5x2 half-block OpenCode terminal (`>_`) corner logo in
/// [`OPENCODE_LEAD_PALETTE`].
pub fn render_opencode_corner_logo(
    busy: bool,
    tick: u64,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let grid = if !busy {
        &CORNER_OPENCODE_IDLE
    } else if tick % 2 == 0 {
        &CORNER_OPENCODE_0
    } else {
        &CORNER_OPENCODE_1
    };
    render_pixel_grid(grid, OPENCODE_LEAD_PALETTE, false, false)
}

/// 5x4 half-block grids for the Codex hexagonal knot corner badge.
const CORNER_CODEX_0: PixelGrid = [
    [O, B, L, B, O],
    [B, L, E, B, L],
    [L, B, E, L, B],
    [O, D, B, D, O],
];

const CORNER_CODEX_1: PixelGrid = [
    [O, L, H, L, O],
    [L, B, E, L, B],
    [B, L, E, B, L],
    [O, B, L, B, O],
];

const CORNER_CODEX_IDLE: PixelGrid = [
    [O, D, B, D, O],
    [D, B, E, D, B],
    [B, D, E, B, D],
    [O, S, D, S, O],
];

/// Renders the 5x2 half-block Codex hexagonal emblem corner logo in
/// [`CODEX_LEAD_PALETTE`].
pub fn render_codex_corner_logo(
    busy: bool,
    tick: u64,
) -> [[SpriteGlyph; SPRITE_WIDTH]; SPRITE_HEIGHT] {
    let grid = if !busy {
        &CORNER_CODEX_IDLE
    } else if tick % 2 == 0 {
        &CORNER_CODEX_0
    } else {
        &CORNER_CODEX_1
    };
    render_pixel_grid(grid, CODEX_LEAD_PALETTE, false, false)
}

/// Compact 2-cell Gemini sparkle badge for degraded 3-line cards.
pub fn render_mini_gemini_logo(busy: bool, tick: u64) -> [SpriteGlyph; MINI_BEE_WIDTH] {
    [
        SpriteGlyph {
            ch: '✦',
            fg: Some(if busy {
                GEMINI_PALETTE.light
            } else {
                GEMINI_PALETTE.accent
            }),
            bg: None,
        },
        SpriteGlyph {
            ch: if busy && tick % 2 == 1 { '✧' } else { ' ' },
            fg: Some(GEMINI_PALETTE.stripe),
            bg: None,
        },
    ]
}

/// Human-readable status text and accent color for a swarm worker's lifecycle state.
pub fn worker_status_badge(state: AgentState) -> (&'static str, &'static str, Color) {
    match state {
        AgentState::Running => ("●", "working", WORKING_GREEN),
        AgentState::Completed => ("○", "waiting", SLEEP_MUTED),
        AgentState::Interrupted => ("×", "stopped", STOPPED_COLOR),
        AgentState::Unknown => ("?", "unknown", SLEEP_MUTED),
    }
}

// ---------------------------------------------------------------------------
// High-definition RGBA sprites (20x16 -> 80x64, mini 8x8 -> 32x32)
// ---------------------------------------------------------------------------

/// Nearest-neighbor upscale factor for crisp Retina/HiDPI pixel edges.
pub const HD_SCALE: u32 = 4;
/// Logical dimensions of a full `5x2` bee sprite.
pub const HD_LOGICAL_WIDTH: usize = 20;
pub const HD_LOGICAL_HEIGHT: usize = 16;
/// Rasterized RGBA dimensions of a full `5x2` bee sprite (`80x64`).
pub const HD_PIXEL_WIDTH: u32 = (HD_LOGICAL_WIDTH as u32) * HD_SCALE;
pub const HD_PIXEL_HEIGHT: u32 = (HD_LOGICAL_HEIGHT as u32) * HD_SCALE;
/// Logical dimensions of a compact `2x1` mini-bee sprite.
pub const MINI_LOGICAL_SIZE: usize = 8;
/// Rasterized RGBA dimensions of a compact `2x1` mini-bee sprite (`32x32`).
pub const MINI_PIXEL_SIZE: u32 = (MINI_LOGICAL_SIZE as u32) * HD_SCALE;

/// Coral-ruby center gem accent on the Queen Bee's crown.
const CROWN_RUBY_RGBA: [u8; 4] = [0xFF, 0x6B, 0x4A, 0xFF];
/// Rosy blush cheek accent.
const BLUSH_RGBA: [u8; 4] = [0xFF, 0x7A, 0x8A, 0xFF];
/// Pure white 1x1 eye highlight glint.
const EYE_GLINT_RGBA: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
/// Translucent cloud-wing tones (pure white -> pale icy blue -> sky -> slate edge).
const CLOUD_WING_0: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xF2];
const CLOUD_WING_1: [u8; 4] = [0xE2, 0xEE, 0xFF, 0xE2];
const CLOUD_WING_2: [u8; 4] = [0xB8, 0xD0, 0xF0, 0xD0];
const CLOUD_WING_3: [u8; 4] = [0x8D, 0xA8, 0xCC, 0xBC];

/// Per-palette Kitty ID stride; must exceed every `SpriteVariant::slot_index`.
pub const SPRITE_VARIANT_STRIDE: u32 = 64;

/// Specific mascot animation/pose variant for HD terminal graphics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpriteVariant {
    QueenWorking0,
    QueenWorking1,
    QueenWaiting,
    WorkerWorking0,
    WorkerWorking1,
    WorkerWaiting,
    WorkerStopped,
    MiniQueen,
    MiniWorkerWorking0,
    MiniWorkerWorking1,
    MiniWorkerWaiting,
    MiniWorkerStopped,
    OctopusLeadWorking0,
    OctopusLeadWorking1,
    OctopusLeadWaiting,
    OctopusAgentWorking0,
    OctopusAgentWorking1,
    OctopusAgentWaiting,
    OctopusAgentStopped,
    MiniOctopusLead,
    MiniOctopusWorking0,
    MiniOctopusWorking1,
    MiniOctopusWaiting,
    MiniOctopusStopped,
    GeminiLogoWorking0,
    GeminiLogoWorking1,
    GeminiLogoIdle,
    MiniGeminiLogo,
    CornerClaudeWorking0,
    CornerClaudeWorking1,
    CornerClaudeIdle,
    CornerGoogleWorking0,
    CornerGoogleWorking1,
    CornerGoogleIdle,
    MonsterAgentWorking0,
    MonsterAgentWorking1,
    MonsterAgentWaiting,
    MonsterAgentStopped,
    MiniMonsterWorking0,
    MiniMonsterWorking1,
    MiniMonsterWaiting,
    MiniMonsterStopped,
    CornerOpenCodeWorking0,
    CornerOpenCodeWorking1,
    CornerOpenCodeIdle,
    RobotLeadWorking0,
    RobotLeadWorking1,
    RobotLeadWaiting,
    RobotAgentWorking0,
    RobotAgentWorking1,
    RobotAgentWaiting,
    RobotAgentStopped,
    MiniRobotLead,
    MiniRobotWorking0,
    MiniRobotWorking1,
    MiniRobotWaiting,
    MiniRobotStopped,
    CornerCodexWorking0,
    CornerCodexWorking1,
    CornerCodexIdle,
}

impl SpriteVariant {
    /// Stable slot index (`0..57`, strictly below [`SPRITE_VARIANT_STRIDE`]) used to derive collision-free Kitty image IDs.
    pub const fn slot_index(self) -> u32 {
        match self {
            Self::QueenWorking0 => 0,
            Self::QueenWorking1 => 1,
            Self::QueenWaiting => 2,
            Self::WorkerWorking0 => 3,
            Self::WorkerWorking1 => 4,
            Self::WorkerWaiting => 5,
            Self::WorkerStopped => 6,
            Self::MiniQueen => 7,
            Self::MiniWorkerWorking0 => 8,
            Self::MiniWorkerWaiting => 9,
            Self::MiniWorkerStopped => 10,
            Self::OctopusLeadWorking0 => 11,
            Self::OctopusLeadWorking1 => 12,
            Self::OctopusLeadWaiting => 13,
            Self::OctopusAgentWorking0 => 14,
            Self::OctopusAgentWorking1 => 15,
            Self::OctopusAgentWaiting => 16,
            Self::OctopusAgentStopped => 17,
            Self::MiniOctopusLead => 18,
            Self::MiniOctopusWorking0 => 19,
            Self::MiniOctopusWorking1 => 23,
            Self::MiniOctopusWaiting => 20,
            Self::MiniOctopusStopped => 21,
            Self::MiniWorkerWorking1 => 22,
            Self::GeminiLogoWorking0 => 24,
            Self::GeminiLogoWorking1 => 25,
            Self::GeminiLogoIdle => 26,
            Self::MiniGeminiLogo => 27,
            Self::CornerClaudeWorking0 => 28,
            Self::CornerClaudeWorking1 => 29,
            Self::CornerClaudeIdle => 30,
            Self::CornerGoogleWorking0 => 31,
            Self::CornerGoogleWorking1 => 32,
            Self::CornerGoogleIdle => 33,
            Self::MonsterAgentWorking0 => 34,
            Self::MonsterAgentWorking1 => 35,
            Self::MonsterAgentWaiting => 36,
            Self::MonsterAgentStopped => 37,
            Self::MiniMonsterWorking0 => 38,
            Self::MiniMonsterWorking1 => 39,
            Self::MiniMonsterWaiting => 40,
            Self::MiniMonsterStopped => 41,
            Self::CornerOpenCodeWorking0 => 42,
            Self::CornerOpenCodeWorking1 => 43,
            Self::CornerOpenCodeIdle => 44,
            Self::RobotLeadWorking0 => 45,
            Self::RobotLeadWorking1 => 46,
            Self::RobotLeadWaiting => 47,
            Self::RobotAgentWorking0 => 48,
            Self::RobotAgentWorking1 => 49,
            Self::RobotAgentWaiting => 50,
            Self::RobotAgentStopped => 51,
            Self::MiniRobotLead => 52,
            Self::MiniRobotWorking0 => 53,
            Self::MiniRobotWorking1 => 54,
            Self::MiniRobotWaiting => 55,
            Self::MiniRobotStopped => 56,
            Self::CornerCodexWorking0 => 57,
            Self::CornerCodexWorking1 => 58,
            Self::CornerCodexIdle => 59,
        }
    }

    pub const fn is_mini(self) -> bool {
        matches!(
            self,
            Self::MiniQueen
                | Self::MiniWorkerWorking0
                | Self::MiniWorkerWorking1
                | Self::MiniWorkerWaiting
                | Self::MiniWorkerStopped
                | Self::MiniOctopusLead
                | Self::MiniOctopusWorking0
                | Self::MiniOctopusWorking1
                | Self::MiniOctopusWaiting
                | Self::MiniOctopusStopped
                | Self::MiniGeminiLogo
                | Self::MiniMonsterWorking0
                | Self::MiniMonsterWorking1
                | Self::MiniMonsterWaiting
                | Self::MiniMonsterStopped
                | Self::MiniRobotLead
                | Self::MiniRobotWorking0
                | Self::MiniRobotWorking1
                | Self::MiniRobotWaiting
                | Self::MiniRobotStopped
        )
    }
}

const _: () = assert!(SpriteVariant::MiniGeminiLogo.slot_index() < SPRITE_VARIANT_STRIDE);
const _: () = assert!(SpriteVariant::CornerClaudeIdle.slot_index() < SPRITE_VARIANT_STRIDE);
const _: () = assert!(SpriteVariant::CornerGoogleIdle.slot_index() < SPRITE_VARIANT_STRIDE);
const _: () = assert!(SpriteVariant::MiniMonsterStopped.slot_index() < SPRITE_VARIANT_STRIDE);
const _: () = assert!(SpriteVariant::MiniRobotStopped.slot_index() < SPRITE_VARIANT_STRIDE);
const _: () = assert!(SpriteVariant::CornerCodexIdle.slot_index() < SPRITE_VARIANT_STRIDE);

/// Lifecycle brightness/saturation modifier for a worker palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaletteTone {
    Vibrant,
    Muted,
    Dimmed,
}

impl PaletteTone {
    pub const fn from_state(state: AgentState) -> Self {
        match state {
            AgentState::Running | AgentState::Completed => Self::Vibrant,
            AgentState::Unknown => Self::Muted,
            AgentState::Interrupted => Self::Dimmed,
        }
    }

    const fn slot_offset(self) -> u32 {
        match self {
            Self::Vibrant => 0,
            Self::Muted => 1,
            Self::Dimmed => 2,
        }
    }
}

/// Compact, hashable palette identifier for caching HD sprites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaletteKey {
    Queen,
    ClaudeLead,
    Gemini,
    Google,
    OpenCodeLead,
    CodexLead,
    Worker { index: u8, tone: PaletteTone },
}

impl PaletteKey {
    pub fn for_worker(name: &str, state: AgentState) -> Self {
        Self::Worker {
            index: worker_palette_index(name) as u8,
            tone: PaletteTone::from_state(state),
        }
    }

    /// Stable palette index (`0..=29`) used to derive collision-free Kitty image IDs.
    pub const fn slot_index(self) -> u32 {
        match self {
            Self::Queen => 0,
            Self::ClaudeLead => 1,
            Self::Gemini => 2,
            Self::Worker { index, tone } => 3 + (index as u32) * 3 + tone.slot_offset(),
            Self::Google => 27,
            Self::OpenCodeLead => 28,
            Self::CodexLead => 29,
        }
    }

    /// Resolves the five-shade [`BeePalette`] represented by this key.
    pub const fn resolve(self) -> BeePalette {
        match self {
            Self::Queen => QUEEN_PALETTE,
            Self::ClaudeLead => CLAUDE_LEAD_PALETTE,
            Self::Gemini => GEMINI_PALETTE,
            Self::Google => GOOGLE_CREATURE_PALETTE,
            Self::OpenCodeLead => OPENCODE_LEAD_PALETTE,
            Self::CodexLead => CODEX_LEAD_PALETTE,
            Self::Worker { index, tone } => {
                let base = WORKER_PALETTES[(index as usize) % WORKER_PALETTES.len()];
                match tone {
                    PaletteTone::Vibrant => base,
                    PaletteTone::Muted => desaturate_palette(base, 50, 75),
                    PaletteTone::Dimmed => desaturate_palette(base, 25, 55),
                }
            }
        }
    }
}

/// Unique key identifying one rasterized HD sprite image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpriteKey {
    pub variant: SpriteVariant,
    pub palette: PaletteKey,
}

/// Screen-space placement for an HD bee sprite, computed purely during `layout()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpritePlacement {
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub rows: u16,
    pub sprite: SpriteKey,
}

/// Rasterized RGBA8888 image ready for upload or PNG encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterizedSprite {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HdPx {
    Empty,
    Light,
    Body,
    Shade,
    Stripe,
    Eye,
    Glint,
    Blush,
    Wing0,
    Wing1,
    Wing2,
    Wing3,
    CrownBright,
    CrownDark,
    CrownRuby,
    SleepZ,
    Horn,
}

const fn color_to_rgba(color: Color, alpha: u8) -> [u8; 4] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b, alpha],
        _ => [0, 0, 0, alpha],
    }
}

const fn resolve_hd_px(px: HdPx, palette: BeePalette, muted_wing: bool) -> [u8; 4] {
    match px {
        HdPx::Empty => [0, 0, 0, 0],
        HdPx::Light => color_to_rgba(palette.light, 0xFF),
        HdPx::Body => color_to_rgba(palette.body, 0xFF),
        HdPx::Shade => color_to_rgba(palette.shade, 0xFF),
        HdPx::Stripe => color_to_rgba(palette.stripe, 0xFF),
        HdPx::Eye => color_to_rgba(EYE_DARK, 0xFF),
        HdPx::Glint => EYE_GLINT_RGBA,
        HdPx::Blush => BLUSH_RGBA,
        HdPx::Wing0 => {
            if muted_wing {
                color_to_rgba(WING_MUTED_LIGHT, 0xD8)
            } else {
                CLOUD_WING_0
            }
        }
        HdPx::Wing1 => {
            if muted_wing {
                color_to_rgba(WING_MUTED_LIGHT, 0xD0)
            } else {
                CLOUD_WING_1
            }
        }
        HdPx::Wing2 => {
            if muted_wing {
                color_to_rgba(WING_MUTED_SHADE, 0xC8)
            } else {
                CLOUD_WING_2
            }
        }
        HdPx::Wing3 => {
            if muted_wing {
                color_to_rgba(WING_MUTED_SHADE, 0xB8)
            } else {
                CLOUD_WING_3
            }
        }
        HdPx::CrownBright => color_to_rgba(CROWN_BRIGHT, 0xFF),
        HdPx::CrownDark => color_to_rgba(CROWN_DARK, 0xFF),
        HdPx::CrownRuby => CROWN_RUBY_RGBA,
        HdPx::SleepZ => color_to_rgba(SLEEP_MUTED, 0xFF),
        HdPx::Horn => color_to_rgba(HORN_IVORY, 0xFF),
    }
}

mod hd_grids {
    use super::{
        HD_LOGICAL_HEIGHT, HD_LOGICAL_WIDTH, HdPx,
        HdPx::{
            Blush as R, Body as B, CrownBright as C, CrownDark as K, CrownRuby as J, Empty as O,
            Eye as E, Glint as G, Horn as H, Light as L, Shade as D, SleepZ as Z, Stripe as S,
            Wing0 as W0, Wing1 as W1, Wing2 as W2, Wing3 as W3,
        },
        MINI_LOGICAL_SIZE,
    };

    pub(super) type HdGrid = [[HdPx; HD_LOGICAL_WIDTH]; HD_LOGICAL_HEIGHT];
    pub(super) type MiniHdGrid = [[HdPx; MINI_LOGICAL_SIZE]; MINI_LOGICAL_SIZE];

    /// Base chubby left-facing bee body on a `20x16` logical grid (`x=3..18, y=5..14`).
    const fn base_bee_grid() -> HdGrid {
        [
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O, O, O, O, O, O, S, S, S, S, S, S, S, S, S, O, O, O, O, O],
            [O, O, O, O, O, S, L, L, S, S, L, L, S, S, B, S, O, O, O, O],
            [O, O, O, O, S, L, L, L, S, S, L, L, S, S, B, B, S, O, O, O],
            [O, O, O, S, L, G, E, L, S, S, B, B, S, S, B, B, S, O, O, O],
            [O, O, O, S, B, E, E, B, S, S, B, B, S, S, B, B, S, S, S, O],
            [O, O, O, S, B, R, R, B, S, S, B, B, S, S, D, D, S, O, O, O],
            [O, O, O, O, S, B, D, D, S, S, D, D, S, S, D, S, O, O, O, O],
            [O, O, O, O, O, S, D, D, S, S, D, D, S, S, S, O, O, O, O, O],
            [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
            [O, O, O, O, O, O, O, S, O, O, O, S, O, O, O, O, O, O, O, O],
            [O; HD_LOGICAL_WIDTH],
        ]
    }

    const fn overlay_queen_crown(mut g: HdGrid) -> HdGrid {
        g[2][5] = C;
        g[2][7] = C;
        g[2][9] = C;
        g[3][5] = C;
        g[3][6] = K;
        g[3][7] = J;
        g[3][8] = K;
        g[3][9] = C;
        g[4][5] = K;
        g[4][6] = K;
        g[4][7] = K;
        g[4][8] = K;
        g[4][9] = K;
        g
    }

    const fn overlay_worker_antennae(mut g: HdGrid) -> HdGrid {
        g[4][6] = S;
        g[3][5] = S;
        g[2][4] = L;
        g[4][9] = S;
        g[3][8] = S;
        g[2][7] = L;
        g
    }

    const fn overlay_cloud_wing(mut g: HdGrid, frame1: bool) -> HdGrid {
        if !frame1 {
            g[1][11] = W0;
            g[1][12] = W0;
            g[1][13] = W1;
            g[1][14] = W1;
            g[2][10] = W0;
            g[2][11] = W0;
            g[2][12] = W0;
            g[2][13] = W1;
            g[2][14] = W1;
            g[2][15] = W2;
            g[3][10] = W1;
            g[3][11] = W0;
            g[3][12] = W1;
            g[3][13] = W1;
            g[3][14] = W2;
            g[3][15] = W2;
            g[3][16] = W3;
            g[4][10] = W2;
            g[4][11] = W1;
            g[4][12] = W2;
            g[4][13] = W2;
            g[4][14] = W2;
            g[4][15] = W3;
            g[4][16] = W3;
            g[5][11] = W3;
            g[5][12] = W2;
            g[5][13] = W3;
            g[5][14] = W3;
            g[5][15] = W3;
        } else {
            g[2][11] = W0;
            g[2][12] = W0;
            g[2][13] = W1;
            g[2][14] = W1;
            g[2][15] = W2;
            g[3][10] = W0;
            g[3][11] = W0;
            g[3][12] = W0;
            g[3][13] = W1;
            g[3][14] = W1;
            g[3][15] = W2;
            g[3][16] = W3;
            g[4][10] = W1;
            g[4][11] = W1;
            g[4][12] = W2;
            g[4][13] = W2;
            g[4][14] = W2;
            g[4][15] = W3;
            g[4][16] = W3;
            g[5][11] = W2;
            g[5][12] = W2;
            g[5][13] = W3;
            g[5][14] = W3;
            g[5][15] = W3;
            g[5][16] = W3;
            g[6][12] = W3;
            g[6][13] = W3;
            g[6][14] = W3;
        }
        g
    }

    const fn overlay_tucked_wing(mut g: HdGrid) -> HdGrid {
        g[4][12] = W1;
        g[4][13] = W1;
        g[4][14] = W2;
        g[4][15] = W2;
        g[5][11] = W2;
        g[5][12] = W1;
        g[5][13] = W2;
        g[5][14] = W2;
        g[5][15] = W3;
        g[5][16] = W3;
        g[6][12] = W3;
        g[6][13] = W3;
        g[6][14] = W3;
        g[6][15] = W3;
        g
    }

    const fn overlay_sleeping_face(mut g: HdGrid, with_z: bool) -> HdGrid {
        // Replace 2x2 open eye with closed `-` horizontal eye (`2x1` dark).
        g[8][5] = L;
        g[8][6] = L;
        g[9][5] = E;
        g[9][6] = E;
        if with_z {
            g[0][0] = Z;
            g[0][1] = Z;
            g[0][2] = Z;
            g[1][2] = Z;
            g[2][1] = Z;
            g[3][0] = Z;
            g[3][1] = Z;
            g[3][2] = Z;
        }
        g
    }

    pub(super) const HD_QUEEN_WORKING_0: HdGrid =
        overlay_cloud_wing(overlay_queen_crown(base_bee_grid()), false);
    pub(super) const HD_QUEEN_WORKING_1: HdGrid =
        overlay_cloud_wing(overlay_queen_crown(base_bee_grid()), true);
    pub(super) const HD_QUEEN_WAITING: HdGrid = overlay_sleeping_face(
        overlay_tucked_wing(overlay_queen_crown(base_bee_grid())),
        true,
    );
    pub(super) const HD_WORKER_WORKING_0: HdGrid =
        overlay_cloud_wing(overlay_worker_antennae(base_bee_grid()), false);
    pub(super) const HD_WORKER_WORKING_1: HdGrid =
        overlay_cloud_wing(overlay_worker_antennae(base_bee_grid()), true);
    pub(super) const HD_WORKER_WAITING: HdGrid = overlay_sleeping_face(
        overlay_tucked_wing(overlay_worker_antennae(base_bee_grid())),
        true,
    );
    pub(super) const HD_WORKER_STOPPED: HdGrid = overlay_sleeping_face(
        overlay_tucked_wing(overlay_worker_antennae(base_bee_grid())),
        false,
    );

    pub(super) const HD_MINI_QUEEN: MiniHdGrid = [
        [O, C, O, C, O, C, O, O],
        [O, K, K, J, K, K, W1, O],
        [O, S, L, L, S, B, W2, O],
        [S, L, G, E, S, B, S, O],
        [S, B, R, B, S, D, S, S],
        [O, S, D, D, S, S, O, O],
        [O, O, S, O, S, O, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_WORKER_WORKING: MiniHdGrid = [
        [O, L, O, L, O, W0, W1, O],
        [O, O, S, O, S, W1, W2, O],
        [O, S, L, L, S, B, S, O],
        [S, L, G, E, S, B, S, O],
        [S, B, R, B, S, D, S, S],
        [O, S, D, D, S, S, O, O],
        [O, O, S, O, S, O, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_WORKER_WORKING_1: MiniHdGrid = [
        [O, L, O, L, O, O, W0, W1],
        [O, O, S, O, S, O, W1, W2],
        [O, S, L, L, S, B, S, O],
        [S, L, G, E, S, B, S, O],
        [S, B, R, B, S, D, S, S],
        [O, S, D, D, S, S, O, O],
        [O, O, S, O, S, O, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_WORKER_WAITING: MiniHdGrid = [
        [Z, Z, Z, O, O, O, O, O],
        [O, Z, O, O, L, O, O, O],
        [Z, Z, Z, O, S, W1, W2, O],
        [O, S, L, L, S, B, S, O],
        [S, L, E, E, S, B, S, O],
        [S, B, R, B, S, D, S, S],
        [O, S, D, D, S, S, O, O],
        [O, O, S, O, S, O, O, O],
    ];

    pub(super) const HD_MINI_WORKER_STOPPED: MiniHdGrid = [
        [O, O, O, O, O, O, O, O],
        [O, O, L, O, L, O, O, O],
        [O, O, O, S, O, W1, W2, O],
        [O, S, L, L, S, B, S, O],
        [S, L, E, E, S, B, S, O],
        [S, B, R, B, S, D, S, S],
        [O, S, D, D, S, S, O, O],
        [O, O, S, O, S, O, O, O],
    ];

    /// Chubby Octopus head (`x=4..16, y=3..10`) + 5 curled tentacles (`y=11..15, x=2..18`).
    const fn base_octopus_grid(pose1: bool) -> HdGrid {
        let head: [[HdPx; HD_LOGICAL_WIDTH]; 11] = [
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O, O, O, O, O, O, O, S, S, S, S, S, S, S, O, O, O, O, O, O],
            [O, O, O, O, O, S, S, L, L, L, B, B, B, B, S, S, O, O, O, O],
            [O, O, O, O, S, L, L, L, B, B, B, B, B, B, B, D, S, O, O, O],
            [O, O, O, O, S, L, L, B, B, B, B, B, B, B, B, D, S, O, O, O],
            [O, O, O, O, S, L, G, E, B, B, B, B, B, G, E, D, S, O, O, O],
            [O, O, O, O, S, B, E, E, B, B, B, B, B, E, E, D, S, O, O, O],
            [O, O, O, O, S, R, R, B, B, B, B, B, B, D, R, R, S, O, O, O],
            [O, O, O, O, O, S, B, B, D, D, D, D, D, D, D, S, O, O, O, O],
        ];
        let tentacles: [[HdPx; HD_LOGICAL_WIDTH]; 5] = if !pose1 {
            [
                [O, O, O, S, B, B, S, B, D, S, B, D, S, B, D, S, B, S, O, O],
                [O, O, S, L, B, S, O, S, D, S, B, D, S, D, S, B, L, S, O, O],
                [O, O, S, B, S, O, S, L, D, S, L, D, S, D, L, S, B, S, O, O],
                [O, O, O, S, O, O, S, B, S, O, S, B, S, O, S, B, S, O, O, O],
                [O, O, O, O, O, O, O, S, O, O, O, S, O, O, O, S, O, O, O, O],
            ]
        } else {
            [
                [O, O, S, L, B, S, O, B, D, S, B, D, S, B, D, O, S, B, L, S],
                [O, O, S, B, S, O, S, D, S, O, B, D, O, S, D, S, O, S, B, S],
                [O, O, O, S, O, O, S, B, L, S, B, L, S, L, B, S, O, O, S, O],
                [O, O, O, O, O, O, O, S, B, S, S, B, S, B, S, O, O, O, O, O],
                [O, O, O, O, O, O, O, O, S, O, O, S, O, S, O, O, O, O, O, O],
            ]
        };
        [
            head[0],
            head[1],
            head[2],
            head[3],
            head[4],
            head[5],
            head[6],
            head[7],
            head[8],
            head[9],
            head[10],
            tentacles[0],
            tentacles[1],
            tentacles[2],
            tentacles[3],
            tentacles[4],
        ]
    }

    const fn overlay_octopus_crown(mut g: HdGrid) -> HdGrid {
        g[0][8] = C;
        g[0][10] = C;
        g[0][12] = C;
        g[1][8] = C;
        g[1][9] = K;
        g[1][10] = J;
        g[1][11] = K;
        g[1][12] = C;
        g[2][8] = K;
        g[2][9] = K;
        g[2][10] = K;
        g[2][11] = K;
        g[2][12] = K;
        g
    }

    const fn overlay_octopus_sleeping(mut g: HdGrid, with_z: bool) -> HdGrid {
        // Closed `-` horizontal eyes (2x1 dark).
        g[7][6] = L;
        g[7][7] = B;
        g[8][6] = E;
        g[8][7] = E;
        g[7][13] = B;
        g[7][14] = B;
        g[8][13] = E;
        g[8][14] = E;
        // Tucked compact tentacles.
        g[11] = [O, O, O, O, S, B, B, S, B, D, S, B, D, S, B, S, O, O, O, O];
        g[12] = [O, O, O, O, S, L, S, S, L, D, S, D, L, S, B, S, O, O, O, O];
        g[13] = [O, O, O, O, O, S, O, O, S, S, O, S, S, O, S, O, O, O, O, O];
        g[14] = [O; HD_LOGICAL_WIDTH];
        g[15] = [O; HD_LOGICAL_WIDTH];
        if with_z {
            g[0][0] = Z;
            g[0][1] = Z;
            g[0][2] = Z;
            g[1][2] = Z;
            g[2][1] = Z;
            g[3][0] = Z;
            g[3][1] = Z;
            g[3][2] = Z;
        }
        g
    }

    pub(super) const HD_OCTOPUS_LEAD_WORKING_0: HdGrid =
        overlay_octopus_crown(base_octopus_grid(false));
    pub(super) const HD_OCTOPUS_LEAD_WORKING_1: HdGrid =
        overlay_octopus_crown(base_octopus_grid(true));
    pub(super) const HD_OCTOPUS_LEAD_WAITING: HdGrid =
        overlay_octopus_sleeping(overlay_octopus_crown(base_octopus_grid(false)), true);
    pub(super) const HD_OCTOPUS_AGENT_WORKING_0: HdGrid = base_octopus_grid(false);
    pub(super) const HD_OCTOPUS_AGENT_WORKING_1: HdGrid = base_octopus_grid(true);
    pub(super) const HD_OCTOPUS_AGENT_WAITING: HdGrid =
        overlay_octopus_sleeping(base_octopus_grid(false), true);
    pub(super) const HD_OCTOPUS_AGENT_STOPPED: HdGrid =
        overlay_octopus_sleeping(base_octopus_grid(false), false);

    pub(super) const HD_MINI_OCTOPUS_LEAD: MiniHdGrid = [
        [O, O, C, O, C, O, C, O],
        [O, O, K, K, J, K, K, O],
        [O, O, S, L, L, B, S, O],
        [O, S, L, G, B, E, D, S],
        [O, S, R, B, B, B, R, S],
        [O, O, S, B, D, D, S, O],
        [O, S, L, S, B, S, L, S],
        [O, S, O, S, O, S, O, O],
    ];

    pub(super) const HD_MINI_OCTOPUS_WORKING: MiniHdGrid = [
        [O, O, O, O, O, O, O, O],
        [O, O, S, L, L, B, S, O],
        [O, S, L, L, B, B, D, S],
        [O, S, L, G, B, E, D, S],
        [O, S, R, B, B, B, R, S],
        [O, O, S, B, D, D, S, O],
        [O, S, L, S, B, S, L, S],
        [O, S, O, S, O, S, O, O],
    ];

    pub(super) const HD_MINI_OCTOPUS_WORKING_1: MiniHdGrid = [
        [O, O, O, O, O, O, O, O],
        [O, O, S, L, L, B, S, O],
        [O, S, L, L, B, B, D, S],
        [O, S, L, G, B, E, D, S],
        [O, S, R, B, B, B, R, S],
        [O, O, S, B, D, D, S, O],
        [S, L, S, B, S, L, S, O],
        [S, O, S, O, S, O, S, O],
    ];

    pub(super) const HD_MINI_OCTOPUS_WAITING: MiniHdGrid = [
        [Z, Z, Z, O, O, O, O, O],
        [O, Z, O, S, L, B, S, O],
        [Z, Z, Z, L, B, B, D, S],
        [O, S, L, E, B, E, D, S],
        [O, S, R, B, B, B, R, S],
        [O, O, S, B, D, D, S, O],
        [O, O, S, L, S, L, S, O],
        [O, O, O, S, O, S, O, O],
    ];

    pub(super) const HD_MINI_OCTOPUS_STOPPED: MiniHdGrid = [
        [O, O, O, O, O, O, O, O],
        [O, O, O, S, L, B, S, O],
        [O, O, S, L, B, B, D, S],
        [O, S, L, E, B, E, D, S],
        [O, S, R, B, B, B, R, S],
        [O, O, S, B, D, D, S, O],
        [O, O, S, L, S, L, S, O],
        [O, O, O, S, O, S, O, O],
    ];

    // Smooth curved 4-point Gemini sparkle (`✦`, 20x16 -> 80x64 RGBA)
    // Gradient: L (#ffffff) -> B (#60c5ff) -> D (#4285f4) -> S (#8b5cf6)
    pub(super) const HD_GEMINI_WORKING_0: HdGrid = [
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
        [O, O, O, G, O, O, O, O, S, D, D, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, D, B, B, D, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, D, B, L, L, B, D, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, D, B, L, L, L, L, B, D, O, O, O, O, O, O],
        [O, O, O, O, D, D, B, L, L, L, L, L, L, B, D, D, O, O, O, O],
        [S, S, S, D, B, B, L, L, L, L, L, L, L, L, B, B, D, S, S, S],
        [S, S, S, D, B, B, L, L, L, L, L, L, L, L, B, B, D, S, S, S],
        [O, O, O, O, D, D, B, L, L, L, L, L, L, B, D, D, O, O, O, O],
        [O, O, O, O, O, O, D, B, L, L, L, L, B, D, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, D, B, L, L, B, D, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, D, B, B, D, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, S, D, D, S, O, O, O, O, G, O, O, O],
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_GEMINI_WORKING_1: HdGrid = [
        [O, O, O, O, O, O, O, O, O, D, D, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, B, B, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, D, B, B, D, O, O, O, O, G, O, O, O],
        [O, O, O, O, O, O, O, O, B, L, L, B, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, B, L, L, L, L, B, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, B, L, L, L, L, L, L, B, O, O, O, O, O, O],
        [O, O, O, O, B, B, L, L, L, L, L, L, L, L, B, B, O, O, O, O],
        [D, D, B, B, L, L, L, L, L, L, L, L, L, L, L, L, B, B, D, D],
        [D, D, B, B, L, L, L, L, L, L, L, L, L, L, L, L, B, B, D, D],
        [O, O, O, O, B, B, L, L, L, L, L, L, L, L, B, B, O, O, O, O],
        [O, O, O, O, O, O, B, L, L, L, L, L, L, B, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, B, L, L, L, L, B, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, B, L, L, B, O, O, O, O, O, O, O, O],
        [O, O, O, G, O, O, O, O, D, B, B, D, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, B, B, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, D, D, O, O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_GEMINI_IDLE: HdGrid = [
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, S, S, S, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, S, D, D, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, S, D, B, B, D, S, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, D, B, B, B, B, D, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, D, B, B, L, L, B, B, D, S, S, O, O, O, O],
        [S, S, S, S, D, D, B, B, L, L, L, L, B, B, D, D, S, S, S, S],
        [S, S, S, S, D, D, B, B, L, L, L, L, B, B, D, D, S, S, S, S],
        [O, O, O, O, S, S, D, B, B, L, L, B, B, D, S, S, O, O, O, O],
        [O, O, O, O, O, O, S, D, B, B, B, B, D, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, S, D, B, B, D, S, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, S, D, D, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, S, S, S, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_GEMINI: MiniHdGrid = [
        [O, O, O, S, S, O, O, O],
        [O, O, O, D, D, O, O, O],
        [O, O, D, B, B, D, O, O],
        [S, D, B, L, L, B, D, S],
        [S, D, B, L, L, B, D, S],
        [O, O, D, B, B, D, O, O],
        [O, O, O, D, D, O, O, O],
        [O, O, O, S, S, O, O, O],
    ];

    /// 20x16 HD Chibi Claude Octopus (C-B) corner logo: round cute dome with specular
    /// shine, crisp dark outline, rosy cheeks, shiny awake eyes, and stubby tentacles.
    pub(super) const HD_CORNER_CLAUDE_WORKING_0: HdGrid = [
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
        [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, L, L, L, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
        [O, S, L, B, B, G, E, B, B, B, B, B, B, G, E, B, B, D, S, O],
        [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
        [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
        [O, O, S, B, D, S, B, D, S, B, D, S, B, D, S, B, D, S, O, O],
        [O, S, B, D, S, O, S, D, S, O, S, D, S, O, S, D, B, S, O, O],
        [O, S, D, S, O, O, O, S, O, O, O, S, O, O, O, S, D, S, O, O],
        [O, O, S, O, O, O, O, O, O, O, O, O, O, O, O, O, S, O, O, O],
    ];

    pub(super) const HD_CORNER_CLAUDE_WORKING_1: HdGrid = [
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
        [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, L, L, L, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
        [O, S, L, B, B, G, E, B, B, B, B, B, B, G, E, B, B, D, S, O],
        [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
        [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
        [O, S, B, D, S, B, D, S, B, D, S, B, D, S, B, D, S, O, O, O],
        [O, S, D, S, O, S, D, S, O, S, D, S, O, S, D, B, S, O, O, O],
        [O, O, S, O, O, O, S, O, O, O, S, O, O, O, S, D, S, O, O, O],
        [O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, S, O, O, O, O],
    ];

    /// Sleeping Chibi Claude Octopus (closed serene eyes, tucked tentacles, NO baked-in `z`).
    pub(super) const HD_CORNER_CLAUDE_IDLE: HdGrid = [
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
        [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, L, L, L, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
        [O, S, L, B, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O],
        [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
        [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
        [O, O, O, S, B, D, S, B, D, S, B, D, S, B, D, S, O, O, O, O],
        [O, O, O, O, S, D, S, O, S, D, S, O, S, D, S, O, O, O, O, O],
        [O, O, O, O, O, S, O, O, O, S, O, O, O, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O],
    ];

    /// 20x16 HD Google/Antigravity Chibi blue horned creature corner logo:
    /// two ivory horns (`H`) on top, glossy blue chibi dome, rosy cheeks, stubby paws.
    pub(super) const HD_CORNER_GOOGLE_WORKING_0: HdGrid = [
        [O, O, O, O, H, H, O, O, O, O, O, O, O, O, H, H, O, O, O, O],
        [O, O, O, H, H, H, S, O, O, O, O, O, O, S, H, H, H, O, O, O],
        [O, O, O, O, H, H, S, S, S, S, S, S, S, S, H, H, O, O, O, O],
        [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
        [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, S, L, B, B, G, E, B, B, B, B, B, B, G, E, B, B, D, S, O],
        [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
        [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
        [O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
        [O, O, O, O, S, S, D, D, S, S, S, S, D, D, S, S, O, O, O, O],
        [O, O, O, O, S, B, D, S, O, O, O, O, S, D, B, S, O, O, O, O],
        [O, O, O, O, O, S, S, O, O, O, O, O, O, S, S, O, O, O, O, O],
    ];

    /// Subtle 1px bounce / paw-lift active frame 1 for the Google chibi horned creature.
    pub(super) const HD_CORNER_GOOGLE_WORKING_1: HdGrid = [
        [O, O, O, H, H, O, O, O, O, O, O, O, O, O, O, H, H, O, O, O],
        [O, O, O, H, H, H, S, S, S, S, S, S, S, S, H, H, H, O, O, O],
        [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
        [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, S, L, B, B, G, E, B, B, B, B, B, B, G, E, B, B, D, S, O],
        [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
        [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
        [O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
        [O, O, O, S, B, D, S, S, S, S, S, S, S, S, D, B, S, O, O, O],
        [O, O, O, O, S, S, O, O, O, O, O, O, O, O, S, S, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O],
    ];

    /// Sleeping Google chibi blue horned creature (closed serene eyes, resting paws, NO baked-in `z`).
    pub(super) const HD_CORNER_GOOGLE_IDLE: HdGrid = [
        [O, O, O, O, H, H, O, O, O, O, O, O, O, O, H, H, O, O, O, O],
        [O, O, O, H, H, H, S, O, O, O, O, O, O, S, H, H, H, O, O, O],
        [O, O, O, O, H, H, S, S, S, S, S, S, S, S, H, H, O, O, O, O],
        [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
        [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, S, L, B, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O],
        [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
        [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
        [O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
        [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
        [O, O, O, O, S, S, D, D, S, S, S, S, D, D, S, S, O, O, O, O],
        [O, O, O, O, S, B, D, S, O, O, O, O, S, D, B, S, O, O, O, O],
        [O, O, O, O, O, S, S, O, O, O, O, O, O, S, S, O, O, O, O, O],
    ];

    /// 20x16 HD compact cute spiky-eared fanged pixel Monster (centered ~10x11 body
    /// matching Bee/Octopus visual scale, distinct from the corner Google horned creature).
    pub(super) const HD_MONSTER_AGENT_WORKING_0: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, O, O, S, O, O, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, O, S, L, B, S, O, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, L, L, L, B, B, B, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, L, G, L, B, B, D, S, O, O, O, O, O, O],
        [O, O, O, O, O, S, L, G, E, B, B, G, E, B, D, S, O, O, O, O],
        [O, O, O, O, O, S, L, E, E, B, B, E, E, B, D, S, O, O, O, O],
        [O, O, O, S, L, B, S, R, B, S, S, B, R, S, B, D, S, O, O, O],
        [O, O, O, O, S, S, B, B, H, B, B, H, B, D, S, S, O, O, O, O],
        [O, O, O, O, O, S, B, L, L, L, L, L, L, D, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, D, L, L, L, L, D, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, B, D, S, S, D, B, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, S, S, O, O, S, S, O, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Frame 1: compact monster cheers with arms raised up and does a tiny 1px happy hop!
    pub(super) const HD_MONSTER_AGENT_WORKING_1: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, O, O, S, O, O, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, O, S, L, B, S, O, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, L, L, L, B, B, B, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, L, G, L, B, B, D, S, O, O, O, O, O, O],
        [O, O, O, S, L, S, L, G, E, B, B, G, E, B, S, D, S, O, O, O],
        [O, O, O, O, S, S, L, E, E, B, B, E, E, B, S, S, O, O, O, O],
        [O, O, O, O, O, S, B, R, B, S, S, B, R, D, S, O, O, O, O, O],
        [O, O, O, O, O, S, B, B, H, B, B, H, B, D, S, O, O, O, O, O],
        [O, O, O, O, O, S, B, L, L, L, L, L, L, D, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, D, L, L, L, L, D, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, B, D, S, S, D, B, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, S, S, O, O, S, S, O, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Resting / stopped compact spiky-eared monster (closed serene eyes, tucked arms, no `z`).
    pub(super) const HD_MONSTER_AGENT_STOPPED: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, O, O, S, O, O, S, O, O, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, O, S, L, B, S, O, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, L, L, L, B, B, B, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, L, G, L, B, B, D, S, O, O, O, O, O, O],
        [O, O, O, O, O, S, L, B, B, B, B, B, B, B, D, S, O, O, O, O],
        [O, O, O, O, O, S, L, E, E, B, B, E, E, B, D, S, O, O, O, O],
        [O, O, O, O, O, S, B, R, B, B, B, B, R, B, D, S, O, O, O, O],
        [O, O, O, O, O, S, B, B, B, S, S, B, B, D, S, O, O, O, O, O],
        [O, O, O, O, O, S, B, L, L, L, L, L, L, D, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, D, L, L, L, L, D, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, S, B, D, S, S, D, B, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, S, S, O, O, S, S, O, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    const fn overlay_monster_z(mut g: HdGrid) -> HdGrid {
        g[0][0] = Z;
        g[0][1] = Z;
        g[0][2] = Z;
        g[1][2] = Z;
        g[2][1] = Z;
        g[3][0] = Z;
        g[3][1] = Z;
        g[3][2] = Z;
        g
    }

    pub(super) const HD_MONSTER_AGENT_WAITING: HdGrid = overlay_monster_z(HD_MONSTER_AGENT_STOPPED);

    pub(super) const HD_MINI_MONSTER_WORKING: MiniHdGrid = [
        [O, O, O, O, O, O, O, O],
        [O, S, O, S, S, O, S, O],
        [O, O, S, L, B, S, O, O],
        [O, S, L, G, E, D, S, O],
        [O, S, R, H, H, R, S, O],
        [O, O, S, L, L, S, O, O],
        [O, O, S, D, D, S, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_MONSTER_WORKING_1: MiniHdGrid = [
        [O, S, O, S, S, O, S, O],
        [O, O, S, L, B, S, O, O],
        [O, S, L, G, E, D, S, O],
        [O, S, R, H, H, R, S, O],
        [O, O, S, L, L, S, O, O],
        [O, O, S, D, D, S, O, O],
        [O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_MONSTER_WAITING: MiniHdGrid = [
        [Z, Z, Z, O, O, O, O, O],
        [O, Z, O, S, S, O, S, O],
        [Z, Z, Z, L, B, S, O, O],
        [O, S, L, E, E, D, S, O],
        [O, S, R, B, B, R, S, O],
        [O, O, S, L, L, S, O, O],
        [O, O, S, D, D, S, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_MONSTER_STOPPED: MiniHdGrid = [
        [O, O, O, O, O, O, O, O],
        [O, S, O, S, S, O, S, O],
        [O, O, S, L, B, S, O, O],
        [O, S, L, E, E, D, S, O],
        [O, S, R, B, B, R, S, O],
        [O, O, S, L, L, S, O, O],
        [O, O, S, D, D, S, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    /// 20x16 HD OpenCode retro terminal (`>_`) corner badge (distinct from the Robot card mascot).
    pub(super) const HD_CORNER_OPENCODE_WORKING_0: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, S, S, S, S, S, S, S, S, S, S, S, S, S, S, O, O, O],
        [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
        [O, O, S, B, S, E, E, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, G, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, E, G, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, E, E, G, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, E, G, E, E, E, L, L, L, E, S, D, S, O, O],
        [O, O, S, B, S, E, G, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
        [O, O, O, S, D, D, D, D, D, D, D, D, D, D, D, D, S, O, O, O],
        [O, O, O, O, O, O, O, S, D, D, D, D, S, O, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, B, B, B, B, B, B, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Frame 1: glowing cursor block pulses bright white (`G`).
    pub(super) const HD_CORNER_OPENCODE_WORKING_1: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, S, S, S, S, S, S, S, S, S, S, S, S, S, S, O, O, O],
        [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
        [O, O, S, L, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
        [O, O, S, B, S, E, E, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, L, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, E, L, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, E, E, L, E, E, G, G, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, E, L, E, E, E, G, G, E, E, S, D, S, O, O],
        [O, O, S, B, S, E, L, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
        [O, O, O, S, D, D, D, D, D, D, D, D, D, D, D, D, S, O, O, O],
        [O, O, O, O, O, O, O, S, D, D, D, D, S, O, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, B, B, B, B, B, B, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Idle OpenCode terminal corner badge (calm dim prompt, NO baked-in `z`).
    pub(super) const HD_CORNER_OPENCODE_IDLE: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, S, S, S, S, S, S, S, S, S, S, S, S, S, S, O, O, O],
        [O, O, S, B, B, B, B, B, B, B, B, B, B, B, D, D, D, S, O, O],
        [O, O, S, B, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
        [O, O, S, D, S, E, E, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, E, B, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, E, E, B, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, E, E, E, B, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, E, E, B, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, E, B, E, E, E, E, E, E, E, E, S, D, S, O, O],
        [O, O, S, D, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
        [O, O, O, S, D, D, D, D, D, D, D, D, D, D, D, D, S, O, O, O],
        [O, O, O, O, O, O, O, S, D, D, D, D, S, O, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, D, D, D, D, D, D, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// 20x16 HD Codex hexagonal blossom emblem corner badge (working frame 0).
    pub(super) const HD_CORNER_CODEX_WORKING_0: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, S, S, B, B, B, B, S, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, B, L, L, G, G, L, L, B, S, S, O, O, O, O],
        [O, O, O, S, B, L, L, B, S, S, S, S, B, L, L, B, S, O, O, O],
        [O, O, S, B, L, B, S, O, O, S, S, O, O, S, B, L, B, S, O, O],
        [O, O, S, L, B, S, O, S, B, L, L, B, S, O, S, B, L, S, O, O],
        [O, S, B, L, S, O, S, B, S, O, O, S, B, S, O, S, L, B, S, O],
        [O, S, L, B, S, S, B, S, O, O, O, O, S, B, S, S, B, L, S, O],
        [O, S, L, B, S, S, B, S, O, O, O, O, S, B, S, S, B, L, S, O],
        [O, S, B, L, S, O, S, B, S, O, O, S, B, S, O, S, L, B, S, O],
        [O, O, S, L, B, S, O, S, B, L, L, B, S, O, S, B, L, S, O, O],
        [O, O, S, B, D, B, S, O, O, S, S, O, O, S, B, D, B, S, O, O],
        [O, O, O, S, D, B, B, D, S, S, S, S, D, B, B, D, S, O, O, O],
        [O, O, O, O, S, S, D, B, B, L, L, B, B, D, S, S, O, O, O, O],
        [O, O, O, O, O, O, S, S, D, D, D, D, S, S, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Frame 1: glowing inner ring pulses bright highlight (`G`).
    pub(super) const HD_CORNER_CODEX_WORKING_1: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, S, S, L, L, L, L, S, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, L, B, B, L, L, B, B, L, S, S, O, O, O, O],
        [O, O, O, S, L, B, B, L, S, S, S, S, L, B, B, L, S, O, O, O],
        [O, O, S, L, B, L, S, O, O, S, S, O, O, S, L, B, L, S, O, O],
        [O, O, S, B, L, S, O, S, L, G, G, L, S, O, S, L, B, S, O, O],
        [O, S, L, B, S, O, S, G, S, O, O, S, G, S, O, S, B, L, S, O],
        [O, S, B, L, S, S, G, S, O, O, O, O, S, G, S, S, L, B, S, O],
        [O, S, B, L, S, S, G, S, O, O, O, O, S, G, S, S, L, B, S, O],
        [O, S, L, B, S, O, S, G, S, O, O, S, G, S, O, S, B, L, S, O],
        [O, O, S, B, L, S, O, S, L, G, G, L, S, O, S, L, B, S, O, O],
        [O, O, S, B, L, B, S, O, O, S, S, O, O, S, B, L, B, S, O, O],
        [O, O, O, S, B, L, L, B, S, S, S, S, B, L, L, B, S, O, O, O],
        [O, O, O, O, S, S, B, L, L, G, G, L, L, B, S, S, O, O, O, O],
        [O, O, O, O, O, O, S, S, B, B, B, B, S, S, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Idle Codex hexagonal emblem corner badge (calm dim ring).
    pub(super) const HD_CORNER_CODEX_IDLE: HdGrid = [
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, S, S, D, D, D, D, S, S, O, O, O, O, O, O],
        [O, O, O, O, S, S, D, B, B, B, B, B, B, D, S, S, O, O, O, O],
        [O, O, O, S, D, B, B, D, S, S, S, S, D, B, B, D, S, O, O, O],
        [O, O, S, D, B, D, S, O, O, S, S, O, O, S, D, B, D, S, O, O],
        [O, O, S, B, D, S, O, S, D, B, B, D, S, O, S, D, B, S, O, O],
        [O, S, D, B, S, O, S, D, S, O, O, S, D, S, O, S, B, D, S, O],
        [O, S, B, D, S, S, D, S, O, O, O, O, S, D, S, S, D, B, S, O],
        [O, S, B, D, S, S, D, S, O, O, O, O, S, D, S, S, D, B, S, O],
        [O, S, D, B, S, O, S, D, S, O, O, S, D, S, O, S, B, D, S, O],
        [O, O, S, B, D, S, O, S, D, B, B, D, S, O, S, D, B, S, O, O],
        [O, O, S, D, D, D, S, O, O, S, S, O, O, S, D, D, D, S, O, O],
        [O, O, O, S, D, D, D, D, S, S, S, S, D, D, D, D, S, O, O, O],
        [O, O, O, O, S, S, D, D, B, B, B, B, D, D, S, S, O, O, O, O],
        [O, O, O, O, O, O, S, S, D, D, D, D, S, S, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ];

    /// Compact 20x16 HD cute pixel Robot (`~10x11` body centered, matching Bee/Octopus/Monster scale).
    const fn base_robot_grid(pose1: bool) -> HdGrid {
        if !pose1 {
            [
                [O; HD_LOGICAL_WIDTH],
                [O; HD_LOGICAL_WIDTH],
                [O; HD_LOGICAL_WIDTH],
                [O; HD_LOGICAL_WIDTH],
                [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
                [O, O, O, O, O, S, L, L, L, B, B, B, B, D, S, O, O, O, O, O],
                [O, O, O, O, S, B, S, E, E, E, E, E, E, S, D, S, O, O, O, O],
                [O, O, O, O, S, B, S, E, G, L, E, G, L, S, D, S, O, O, O, O],
                [O, O, O, O, O, S, B, S, E, E, E, E, S, D, S, O, O, O, O, O],
                [O, O, O, O, O, O, S, S, B, B, B, D, S, S, O, O, O, O, O, O],
                [O, O, O, S, L, S, B, B, L, R, L, B, D, S, D, S, O, O, O, O],
                [O, O, O, O, S, S, B, B, B, B, B, D, D, S, S, O, O, O, O, O],
                [O, O, O, O, O, O, S, D, D, D, D, D, S, O, O, O, O, O, O, O],
                [O, O, O, O, O, O, S, B, S, O, O, S, D, S, O, O, O, O, O, O],
                [O, O, O, O, O, O, O, S, O, O, O, O, S, O, O, O, O, O, O, O],
                [O; HD_LOGICAL_WIDTH],
            ]
        } else {
            [
                [O; HD_LOGICAL_WIDTH],
                [O; HD_LOGICAL_WIDTH],
                [O; HD_LOGICAL_WIDTH],
                [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
                [O, O, O, O, O, S, L, L, L, B, B, B, B, D, S, O, O, O, O, O],
                [O, O, O, O, S, B, S, E, E, E, E, E, E, S, D, S, O, O, O, O],
                [O, O, O, O, S, B, S, E, G, L, E, G, L, S, D, S, O, O, O, O],
                [O, O, O, S, L, S, B, S, E, E, E, E, S, D, S, D, S, O, O, O],
                [O, O, O, O, S, S, S, S, B, B, B, D, S, S, S, S, O, O, O, O],
                [O, O, O, O, O, O, S, B, L, R, L, B, D, S, O, O, O, O, O, O],
                [O, O, O, O, O, O, S, B, B, B, B, D, D, S, O, O, O, O, O, O],
                [O, O, O, O, O, O, S, D, D, D, D, D, S, O, O, O, O, O, O, O],
                [O, O, O, O, O, O, S, B, S, O, O, S, D, S, O, O, O, O, O, O],
                [O, O, O, O, O, O, O, S, O, O, O, O, S, O, O, O, O, O, O, O],
                [O; HD_LOGICAL_WIDTH],
                [O; HD_LOGICAL_WIDTH],
            ]
        }
    }

    const fn overlay_robot_antenna(mut g: HdGrid, hopped: bool) -> HdGrid {
        if !hopped {
            g[2][9] = G;
            g[2][10] = L;
            g[3][9] = S;
            g[3][10] = S;
        } else {
            g[1][9] = G;
            g[1][10] = L;
            g[2][9] = S;
            g[2][10] = S;
        }
        g
    }

    const fn overlay_robot_crown(mut g: HdGrid, hopped: bool) -> HdGrid {
        let base_y = if hopped { 0 } else { 1 };
        g[base_y][8] = C;
        g[base_y][10] = C;
        g[base_y][12] = C;
        g[base_y + 1][8] = C;
        g[base_y + 1][9] = K;
        g[base_y + 1][10] = J;
        g[base_y + 1][11] = K;
        g[base_y + 1][12] = C;
        g[base_y + 2][8] = K;
        g[base_y + 2][9] = K;
        g[base_y + 2][10] = K;
        g[base_y + 2][11] = K;
        g[base_y + 2][12] = K;
        g
    }

    const fn overlay_robot_sleeping(mut g: HdGrid, with_z: bool) -> HdGrid {
        // Dim/closed horizontal visor eyes instead of bright white glints.
        g[7][8] = B;
        g[7][9] = B;
        g[7][11] = B;
        g[7][12] = B;
        // Tuck arms inward.
        g[10][3] = O;
        g[10][4] = O;
        g[10][5] = S;
        g[10][14] = S;
        g[10][15] = O;
        g[11][4] = O;
        g[11][5] = S;
        g[11][14] = O;
        if with_z {
            g = overlay_monster_z(g);
        }
        g
    }

    pub(super) const HD_ROBOT_LEAD_WORKING_0: HdGrid =
        overlay_robot_crown(base_robot_grid(false), false);
    pub(super) const HD_ROBOT_LEAD_WORKING_1: HdGrid =
        overlay_robot_crown(base_robot_grid(true), true);
    pub(super) const HD_ROBOT_LEAD_WAITING: HdGrid =
        overlay_robot_sleeping(overlay_robot_crown(base_robot_grid(false), false), true);
    pub(super) const HD_ROBOT_AGENT_WORKING_0: HdGrid =
        overlay_robot_antenna(base_robot_grid(false), false);
    pub(super) const HD_ROBOT_AGENT_WORKING_1: HdGrid =
        overlay_robot_antenna(base_robot_grid(true), true);
    pub(super) const HD_ROBOT_AGENT_WAITING: HdGrid =
        overlay_robot_sleeping(overlay_robot_antenna(base_robot_grid(false), false), true);
    pub(super) const HD_ROBOT_AGENT_STOPPED: HdGrid =
        overlay_robot_sleeping(overlay_robot_antenna(base_robot_grid(false), false), false);

    pub(super) const HD_MINI_ROBOT_LEAD: MiniHdGrid = [
        [O, O, C, O, C, O, C, O],
        [O, O, K, K, J, K, K, O],
        [O, S, L, L, B, B, S, O],
        [O, S, E, G, E, G, S, O],
        [O, O, S, B, R, D, S, O],
        [O, O, S, B, B, D, S, O],
        [O, O, S, D, O, D, S, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_ROBOT_WORKING: MiniHdGrid = [
        [O, O, O, G, L, O, O, O],
        [O, S, S, S, S, S, S, O],
        [O, S, L, L, B, D, S, O],
        [O, S, E, G, E, G, S, O],
        [S, B, S, B, R, D, S, D],
        [O, O, S, B, B, D, S, O],
        [O, O, S, D, O, D, S, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_ROBOT_WORKING_1: MiniHdGrid = [
        [O, O, O, G, L, O, O, O],
        [O, S, S, S, S, S, S, O],
        [S, B, L, L, B, D, S, D],
        [O, S, E, G, E, G, S, O],
        [O, O, S, B, R, D, S, O],
        [O, O, S, D, O, D, S, O],
        [O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_ROBOT_WAITING: MiniHdGrid = [
        [Z, Z, Z, O, G, O, O, O],
        [O, Z, O, S, S, S, S, O],
        [Z, Z, Z, L, B, D, S, O],
        [O, S, E, B, E, B, S, O],
        [O, O, S, B, R, D, S, O],
        [O, O, S, B, B, D, S, O],
        [O, O, S, D, O, D, S, O],
        [O, O, O, O, O, O, O, O],
    ];

    pub(super) const HD_MINI_ROBOT_STOPPED: MiniHdGrid = [
        [O, O, O, S, S, O, O, O],
        [O, S, S, S, S, S, S, O],
        [O, S, L, B, B, D, S, O],
        [O, S, E, B, E, B, S, O],
        [O, O, S, B, D, D, S, O],
        [O, O, S, D, O, D, S, O],
        [O, O, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, O],
    ];
}

fn upscale_nearest<const W: usize, const H: usize>(
    grid: &[[HdPx; W]; H],
    palette: BeePalette,
    muted_wing: bool,
) -> RasterizedSprite {
    let scale = HD_SCALE as usize;
    let out_w = W * scale;
    let out_h = H * scale;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for (ly, row) in grid.iter().enumerate() {
        for (lx, &px) in row.iter().enumerate() {
            let color = resolve_hd_px(px, palette, muted_wing);
            if color[3] == 0 {
                continue;
            }
            for sy in 0..scale {
                let py = ly * scale + sy;
                let row_off = py * out_w * 4;
                for sx in 0..scale {
                    let px_idx = row_off + (lx * scale + sx) * 4;
                    rgba[px_idx..px_idx + 4].copy_from_slice(&color);
                }
            }
        }
    }
    RasterizedSprite {
        width: out_w as u32,
        height: out_h as u32,
        rgba,
    }
}

/// Lazily rasterizes an HD sprite into `4x` nearest-neighbor RGBA8888 pixels
/// (`80x64` for full bees, `32x32` for mini-bees).
///
/// Called only by `GfxSession` on cache miss (never during `layout()`).
pub fn rasterize_sprite_rgba(key: SpriteKey) -> RasterizedSprite {
    let palette = key.palette.resolve();
    let muted_wing = matches!(
        key.variant,
        SpriteVariant::WorkerStopped | SpriteVariant::MiniWorkerStopped
    );
    match key.variant {
        SpriteVariant::QueenWorking0 => {
            upscale_nearest(&hd_grids::HD_QUEEN_WORKING_0, palette, muted_wing)
        }
        SpriteVariant::QueenWorking1 => {
            upscale_nearest(&hd_grids::HD_QUEEN_WORKING_1, palette, muted_wing)
        }
        SpriteVariant::QueenWaiting => {
            upscale_nearest(&hd_grids::HD_QUEEN_WAITING, palette, muted_wing)
        }
        SpriteVariant::WorkerWorking0 => {
            upscale_nearest(&hd_grids::HD_WORKER_WORKING_0, palette, muted_wing)
        }
        SpriteVariant::WorkerWorking1 => {
            upscale_nearest(&hd_grids::HD_WORKER_WORKING_1, palette, muted_wing)
        }
        SpriteVariant::WorkerWaiting => {
            upscale_nearest(&hd_grids::HD_WORKER_WAITING, palette, muted_wing)
        }
        SpriteVariant::WorkerStopped => {
            upscale_nearest(&hd_grids::HD_WORKER_STOPPED, palette, muted_wing)
        }
        SpriteVariant::MiniQueen => upscale_nearest(&hd_grids::HD_MINI_QUEEN, palette, muted_wing),
        SpriteVariant::MiniWorkerWorking0 => {
            upscale_nearest(&hd_grids::HD_MINI_WORKER_WORKING, palette, muted_wing)
        }
        SpriteVariant::MiniWorkerWorking1 => {
            upscale_nearest(&hd_grids::HD_MINI_WORKER_WORKING_1, palette, muted_wing)
        }
        SpriteVariant::MiniWorkerWaiting => {
            upscale_nearest(&hd_grids::HD_MINI_WORKER_WAITING, palette, muted_wing)
        }
        SpriteVariant::MiniWorkerStopped => {
            upscale_nearest(&hd_grids::HD_MINI_WORKER_STOPPED, palette, muted_wing)
        }
        SpriteVariant::OctopusLeadWorking0 => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_LEAD_WORKING_0, palette, false)
        }
        SpriteVariant::OctopusLeadWorking1 => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_LEAD_WORKING_1, palette, false)
        }
        SpriteVariant::OctopusLeadWaiting => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_LEAD_WAITING, palette, false)
        }
        SpriteVariant::OctopusAgentWorking0 => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_AGENT_WORKING_0, palette, false)
        }
        SpriteVariant::OctopusAgentWorking1 => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_AGENT_WORKING_1, palette, false)
        }
        SpriteVariant::OctopusAgentWaiting => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_AGENT_WAITING, palette, false)
        }
        SpriteVariant::OctopusAgentStopped => {
            upscale_nearest(&hd_grids::HD_OCTOPUS_AGENT_STOPPED, palette, false)
        }
        SpriteVariant::MiniOctopusLead => {
            upscale_nearest(&hd_grids::HD_MINI_OCTOPUS_LEAD, palette, false)
        }
        SpriteVariant::MiniOctopusWorking0 => {
            upscale_nearest(&hd_grids::HD_MINI_OCTOPUS_WORKING, palette, false)
        }
        SpriteVariant::MiniOctopusWorking1 => {
            upscale_nearest(&hd_grids::HD_MINI_OCTOPUS_WORKING_1, palette, false)
        }
        SpriteVariant::MiniOctopusWaiting => {
            upscale_nearest(&hd_grids::HD_MINI_OCTOPUS_WAITING, palette, false)
        }
        SpriteVariant::MiniOctopusStopped => {
            upscale_nearest(&hd_grids::HD_MINI_OCTOPUS_STOPPED, palette, false)
        }
        SpriteVariant::GeminiLogoWorking0 => {
            upscale_nearest(&hd_grids::HD_GEMINI_WORKING_0, palette, false)
        }
        SpriteVariant::GeminiLogoWorking1 => {
            upscale_nearest(&hd_grids::HD_GEMINI_WORKING_1, palette, false)
        }
        SpriteVariant::GeminiLogoIdle => upscale_nearest(&hd_grids::HD_GEMINI_IDLE, palette, false),
        SpriteVariant::MiniGeminiLogo => upscale_nearest(&hd_grids::HD_MINI_GEMINI, palette, false),
        SpriteVariant::CornerClaudeWorking0 => {
            upscale_nearest(&hd_grids::HD_CORNER_CLAUDE_WORKING_0, palette, false)
        }
        SpriteVariant::CornerClaudeWorking1 => {
            upscale_nearest(&hd_grids::HD_CORNER_CLAUDE_WORKING_1, palette, false)
        }
        SpriteVariant::CornerClaudeIdle => {
            upscale_nearest(&hd_grids::HD_CORNER_CLAUDE_IDLE, palette, false)
        }
        SpriteVariant::CornerGoogleWorking0 => {
            upscale_nearest(&hd_grids::HD_CORNER_GOOGLE_WORKING_0, palette, false)
        }
        SpriteVariant::CornerGoogleWorking1 => {
            upscale_nearest(&hd_grids::HD_CORNER_GOOGLE_WORKING_1, palette, false)
        }
        SpriteVariant::CornerGoogleIdle => {
            upscale_nearest(&hd_grids::HD_CORNER_GOOGLE_IDLE, palette, false)
        }
        SpriteVariant::MonsterAgentWorking0 => {
            upscale_nearest(&hd_grids::HD_MONSTER_AGENT_WORKING_0, palette, false)
        }
        SpriteVariant::MonsterAgentWorking1 => {
            upscale_nearest(&hd_grids::HD_MONSTER_AGENT_WORKING_1, palette, false)
        }
        SpriteVariant::MonsterAgentWaiting => {
            upscale_nearest(&hd_grids::HD_MONSTER_AGENT_WAITING, palette, false)
        }
        SpriteVariant::MonsterAgentStopped => {
            upscale_nearest(&hd_grids::HD_MONSTER_AGENT_STOPPED, palette, false)
        }
        SpriteVariant::MiniMonsterWorking0 => {
            upscale_nearest(&hd_grids::HD_MINI_MONSTER_WORKING, palette, false)
        }
        SpriteVariant::MiniMonsterWorking1 => {
            upscale_nearest(&hd_grids::HD_MINI_MONSTER_WORKING_1, palette, false)
        }
        SpriteVariant::MiniMonsterWaiting => {
            upscale_nearest(&hd_grids::HD_MINI_MONSTER_WAITING, palette, false)
        }
        SpriteVariant::MiniMonsterStopped => {
            upscale_nearest(&hd_grids::HD_MINI_MONSTER_STOPPED, palette, false)
        }
        SpriteVariant::CornerOpenCodeWorking0 => {
            upscale_nearest(&hd_grids::HD_CORNER_OPENCODE_WORKING_0, palette, false)
        }
        SpriteVariant::CornerOpenCodeWorking1 => {
            upscale_nearest(&hd_grids::HD_CORNER_OPENCODE_WORKING_1, palette, false)
        }
        SpriteVariant::CornerOpenCodeIdle => {
            upscale_nearest(&hd_grids::HD_CORNER_OPENCODE_IDLE, palette, false)
        }
        SpriteVariant::CornerCodexWorking0 => {
            upscale_nearest(&hd_grids::HD_CORNER_CODEX_WORKING_0, palette, false)
        }
        SpriteVariant::CornerCodexWorking1 => {
            upscale_nearest(&hd_grids::HD_CORNER_CODEX_WORKING_1, palette, false)
        }
        SpriteVariant::CornerCodexIdle => {
            upscale_nearest(&hd_grids::HD_CORNER_CODEX_IDLE, palette, false)
        }
        SpriteVariant::RobotLeadWorking0 => {
            upscale_nearest(&hd_grids::HD_ROBOT_LEAD_WORKING_0, palette, false)
        }
        SpriteVariant::RobotLeadWorking1 => {
            upscale_nearest(&hd_grids::HD_ROBOT_LEAD_WORKING_1, palette, false)
        }
        SpriteVariant::RobotLeadWaiting => {
            upscale_nearest(&hd_grids::HD_ROBOT_LEAD_WAITING, palette, false)
        }
        SpriteVariant::RobotAgentWorking0 => {
            upscale_nearest(&hd_grids::HD_ROBOT_AGENT_WORKING_0, palette, false)
        }
        SpriteVariant::RobotAgentWorking1 => {
            upscale_nearest(&hd_grids::HD_ROBOT_AGENT_WORKING_1, palette, false)
        }
        SpriteVariant::RobotAgentWaiting => {
            upscale_nearest(&hd_grids::HD_ROBOT_AGENT_WAITING, palette, false)
        }
        SpriteVariant::RobotAgentStopped => {
            upscale_nearest(&hd_grids::HD_ROBOT_AGENT_STOPPED, palette, false)
        }
        SpriteVariant::MiniRobotLead => {
            upscale_nearest(&hd_grids::HD_MINI_ROBOT_LEAD, palette, false)
        }
        SpriteVariant::MiniRobotWorking0 => {
            upscale_nearest(&hd_grids::HD_MINI_ROBOT_WORKING, palette, false)
        }
        SpriteVariant::MiniRobotWorking1 => {
            upscale_nearest(&hd_grids::HD_MINI_ROBOT_WORKING_1, palette, false)
        }
        SpriteVariant::MiniRobotWaiting => {
            upscale_nearest(&hd_grids::HD_MINI_ROBOT_WAITING, palette, false)
        }
        SpriteVariant::MiniRobotStopped => {
            upscale_nearest(&hd_grids::HD_MINI_ROBOT_STOPPED, palette, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_palette_is_deterministic_and_spreads_across_names() {
        let names = [
            "cli-dev",
            "discovery-dev",
            "monitor",
            "swarm-tree-dev",
            "swarm-ui-dev",
            "verifier",
        ];
        for name in names {
            assert_eq!(worker_palette(name), worker_palette(name));
        }
        let distinct: std::collections::HashSet<usize> =
            names.iter().map(|n| worker_palette_index(n)).collect();
        assert!(
            distinct.len() >= 3,
            "palette should spread across roster names: {distinct:?}"
        );
    }

    #[test]
    fn queen_bee_has_crown_wing_and_half_blocks() {
        let sprite = render_bee(
            BeeKind::Queen {
                busy: true,
                tick: 0,
            },
            QUEEN_PALETTE,
        );
        // Crown sits on top row cols 0..=2.
        assert_eq!(sprite[0][0].fg, Some(CROWN_BRIGHT));
        assert_eq!(sprite[0][1].fg, Some(CROWN_BRIGHT));
        assert_eq!(sprite[0][2].fg, Some(CROWN_BRIGHT));
        // Uses half-block characters.
        let chars: Vec<char> = sprite.iter().flatten().map(|g| g.ch).collect();
        assert!(chars.contains(&'▀') && chars.contains(&'▄') && chars.contains(&'█'));
    }

    #[test]
    fn sleeping_worker_has_z_mark_and_awake_worker_does_not() {
        let palette = worker_palette("cli-dev");
        let awake = render_bee(
            BeeKind::Worker {
                state: AgentState::Running,
                tick: 0,
            },
            palette,
        );
        let asleep = render_bee(
            BeeKind::Worker {
                state: AgentState::Completed,
                tick: 0,
            },
            palette,
        );
        assert_ne!(awake[0][0].ch, 'z');
        assert!(awake.iter().flatten().all(|g| g.ch != 'z'));
        assert_eq!(asleep[0][0].ch, 'z');
        assert_eq!(asleep[0][0].fg, Some(SLEEP_MUTED));
    }

    #[test]
    fn stopped_worker_palette_is_dimmed_relative_to_running() {
        let running = effective_worker_palette("cli-dev", AgentState::Running);
        let stopped = effective_worker_palette("cli-dev", AgentState::Interrupted);
        assert_ne!(running.accent, stopped.accent);
        if let (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) = (running.accent, stopped.accent) {
            let sum_run = u16::from(r1) + u16::from(g1) + u16::from(b1);
            let sum_stop = u16::from(r2) + u16::from(g2) + u16::from(b2);
            assert!(
                sum_stop < sum_run,
                "stopped accent should be dimmer: {sum_stop} < {sum_run}"
            );
        }
    }

    fn hd_pixel_at(sprite: &RasterizedSprite, lx: usize, ly: usize) -> [u8; 4] {
        let px = lx * HD_SCALE as usize;
        let py = ly * HD_SCALE as usize;
        let idx = (py * sprite.width as usize + px) * 4;
        [
            sprite.rgba[idx],
            sprite.rgba[idx + 1],
            sprite.rgba[idx + 2],
            sprite.rgba[idx + 3],
        ]
    }

    #[test]
    fn hd_full_and_mini_sprites_rasterize_to_expected_dimensions_and_4x_blocks() {
        let queen = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::QueenWorking0,
            palette: PaletteKey::Queen,
        });
        assert_eq!(queen.width, 80);
        assert_eq!(queen.height, 64);
        assert_eq!(queen.rgba.len(), 80 * 64 * 4);
        // Top-left corner is transparent, and every 4x4 block is uniform (nearest-neighbor).
        assert_eq!(hd_pixel_at(&queen, 0, 0), [0, 0, 0, 0]);
        for ly in 0..HD_LOGICAL_HEIGHT {
            for lx in 0..HD_LOGICAL_WIDTH {
                let first = hd_pixel_at(&queen, lx, ly);
                for dy in 0..4 {
                    for dx in 0..4 {
                        let px = lx * 4 + dx;
                        let py = ly * 4 + dy;
                        let idx = (py * 80 + px) * 4;
                        assert_eq!(&queen.rgba[idx..idx + 4], &first);
                    }
                }
            }
        }

        let mini = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::MiniQueen,
            palette: PaletteKey::Queen,
        });
        assert_eq!(mini.width, 32);
        assert_eq!(mini.height, 32);
        assert_eq!(mini.rgba.len(), 32 * 32 * 4);
    }

    #[test]
    fn hd_queen_working_vs_waiting_and_flutter_frames_match_anatomy() {
        let q0 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::QueenWorking0,
            palette: PaletteKey::Queen,
        });
        let q1 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::QueenWorking1,
            palette: PaletteKey::Queen,
        });
        let qw = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::QueenWaiting,
            palette: PaletteKey::Queen,
        });
        // Crown ruby accent + bright crown tips present on all Queen variants.
        assert_eq!(hd_pixel_at(&q0, 7, 3), CROWN_RUBY_RGBA);
        assert_eq!(hd_pixel_at(&qw, 7, 3), CROWN_RUBY_RGBA);
        assert_eq!(hd_pixel_at(&qw, 5, 2), color_to_rgba(CROWN_BRIGHT, 0xFF));
        // Working has 1x1 white glint in 2x2 eye and no `z`; flutter frames differ.
        assert_eq!(hd_pixel_at(&q0, 5, 8), EYE_GLINT_RGBA);
        assert_eq!(hd_pixel_at(&q0, 0, 0), [0, 0, 0, 0]);
        assert_ne!(q0.rgba, q1.rgba);
        // Waiting Queen has sleeping `z` in top-left and closed horizontal `-` eye.
        assert_eq!(hd_pixel_at(&qw, 0, 0), color_to_rgba(SLEEP_MUTED, 0xFF));
        assert_eq!(hd_pixel_at(&qw, 5, 9), color_to_rgba(EYE_DARK, 0xFF));
        assert_eq!(hd_pixel_at(&qw, 6, 9), color_to_rgba(EYE_DARK, 0xFF));
        assert_eq!(hd_pixel_at(&qw, 5, 10), BLUSH_RGBA);
    }

    #[test]
    fn hd_worker_uses_deterministic_palette_and_unique_slot_ids() {
        let key_a = PaletteKey::for_worker("swarm-align-dev", AgentState::Running);
        let key_b = PaletteKey::for_worker("swarm-align-dev", AgentState::Interrupted);
        assert_eq!(
            key_a.resolve(),
            effective_worker_palette("swarm-align-dev", AgentState::Running)
        );
        assert_eq!(
            key_b.resolve(),
            effective_worker_palette("swarm-align-dev", AgentState::Interrupted)
        );
        let mut seen = std::collections::HashSet::new();
        let variants = [
            SpriteVariant::QueenWorking0,
            SpriteVariant::QueenWorking1,
            SpriteVariant::QueenWaiting,
            SpriteVariant::WorkerWorking0,
            SpriteVariant::WorkerWorking1,
            SpriteVariant::WorkerWaiting,
            SpriteVariant::WorkerStopped,
            SpriteVariant::MiniQueen,
            SpriteVariant::MiniWorkerWorking0,
            SpriteVariant::MiniWorkerWorking1,
            SpriteVariant::MiniWorkerWaiting,
            SpriteVariant::MiniWorkerStopped,
            SpriteVariant::OctopusLeadWorking0,
            SpriteVariant::OctopusLeadWorking1,
            SpriteVariant::OctopusLeadWaiting,
            SpriteVariant::OctopusAgentWorking0,
            SpriteVariant::OctopusAgentWorking1,
            SpriteVariant::OctopusAgentWaiting,
            SpriteVariant::OctopusAgentStopped,
            SpriteVariant::MiniOctopusLead,
            SpriteVariant::MiniOctopusWorking0,
            SpriteVariant::MiniOctopusWorking1,
            SpriteVariant::MiniOctopusWaiting,
            SpriteVariant::MiniOctopusStopped,
            SpriteVariant::GeminiLogoWorking0,
            SpriteVariant::GeminiLogoWorking1,
            SpriteVariant::GeminiLogoIdle,
            SpriteVariant::MiniGeminiLogo,
            SpriteVariant::CornerClaudeWorking0,
            SpriteVariant::CornerClaudeWorking1,
            SpriteVariant::CornerClaudeIdle,
            SpriteVariant::CornerGoogleWorking0,
            SpriteVariant::CornerGoogleWorking1,
            SpriteVariant::CornerGoogleIdle,
            SpriteVariant::MonsterAgentWorking0,
            SpriteVariant::MonsterAgentWorking1,
            SpriteVariant::MonsterAgentWaiting,
            SpriteVariant::MonsterAgentStopped,
            SpriteVariant::MiniMonsterWorking0,
            SpriteVariant::MiniMonsterWorking1,
            SpriteVariant::MiniMonsterWaiting,
            SpriteVariant::MiniMonsterStopped,
            SpriteVariant::CornerOpenCodeWorking0,
            SpriteVariant::CornerOpenCodeWorking1,
            SpriteVariant::CornerOpenCodeIdle,
            SpriteVariant::RobotLeadWorking0,
            SpriteVariant::RobotLeadWorking1,
            SpriteVariant::RobotLeadWaiting,
            SpriteVariant::RobotAgentWorking0,
            SpriteVariant::RobotAgentWorking1,
            SpriteVariant::RobotAgentWaiting,
            SpriteVariant::RobotAgentStopped,
            SpriteVariant::MiniRobotLead,
            SpriteVariant::MiniRobotWorking0,
            SpriteVariant::MiniRobotWorking1,
            SpriteVariant::MiniRobotWaiting,
            SpriteVariant::MiniRobotStopped,
        ];
        for idx in 0..WORKER_PALETTES.len() as u8 {
            for tone in [
                PaletteTone::Vibrant,
                PaletteTone::Muted,
                PaletteTone::Dimmed,
            ] {
                let p = PaletteKey::Worker { index: idx, tone };
                for v in variants {
                    let id = p.slot_index() * SPRITE_VARIANT_STRIDE + v.slot_index();
                    assert!(seen.insert(id), "duplicate slot id {id}");
                }
            }
        }
        for p in [
            PaletteKey::Queen,
            PaletteKey::ClaudeLead,
            PaletteKey::Gemini,
            PaletteKey::Google,
            PaletteKey::OpenCodeLead,
        ] {
            for v in variants {
                let id = p.slot_index() * SPRITE_VARIANT_STRIDE + v.slot_index();
                assert!(seen.insert(id), "duplicate lead slot id {id}");
            }
        }
    }

    #[test]
    fn hd_and_halfblock_octopus_sprites_render_crown_tentacles_and_z() {
        let lead_hb = render_octopus(
            OctopusKind::Lead {
                busy: true,
                tick: 0,
            },
            CLAUDE_LEAD_PALETTE,
        );
        assert_eq!(lead_hb[0][1].fg, Some(CROWN_BRIGHT));
        assert_eq!(lead_hb[0][3].fg, Some(CROWN_BRIGHT));
        let lead_hb1 = render_octopus(
            OctopusKind::Lead {
                busy: true,
                tick: 1,
            },
            CLAUDE_LEAD_PALETTE,
        );
        assert_ne!(lead_hb, lead_hb1, "tentacles should wiggle across ticks");

        let idle_hb = render_octopus(
            OctopusKind::Lead {
                busy: false,
                tick: 0,
            },
            CLAUDE_LEAD_PALETTE,
        );
        assert_eq!(idle_hb[0][0].ch, 'z');
        assert_eq!(idle_hb[0][0].fg, Some(SLEEP_MUTED));

        let o0 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::OctopusLeadWorking0,
            palette: PaletteKey::ClaudeLead,
        });
        let o1 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::OctopusLeadWorking1,
            palette: PaletteKey::ClaudeLead,
        });
        let ow = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::OctopusLeadWaiting,
            palette: PaletteKey::ClaudeLead,
        });
        assert_eq!((o0.width, o0.height), (80, 64));
        assert_ne!(o0.rgba, o1.rgba);
        assert_eq!(hd_pixel_at(&o0, 10, 1), CROWN_RUBY_RGBA);
        assert_eq!(hd_pixel_at(&o0, 6, 7), EYE_GLINT_RGBA);
        assert_eq!(hd_pixel_at(&o0, 0, 0), [0, 0, 0, 0]);
        assert_eq!(hd_pixel_at(&ow, 0, 0), color_to_rgba(SLEEP_MUTED, 0xFF));
        assert_eq!(hd_pixel_at(&ow, 6, 8), color_to_rgba(EYE_DARK, 0xFF));
        assert_eq!(hd_pixel_at(&ow, 5, 9), BLUSH_RGBA);

        for variant in [
            SpriteVariant::MiniOctopusLead,
            SpriteVariant::MiniOctopusWorking0,
            SpriteVariant::MiniOctopusWorking1,
            SpriteVariant::MiniOctopusWaiting,
            SpriteVariant::MiniOctopusStopped,
        ] {
            let mini = rasterize_sprite_rgba(SpriteKey {
                variant,
                palette: PaletteKey::ClaudeLead,
            });
            assert_eq!((mini.width, mini.height), (32, 32));
            assert!(mini.rgba.iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn corner_chibi_claude_octopus_and_google_horned_creature_render_half_block_and_hd() {
        // 1) Google blue horned chibi creature (active 0/1 + idle, half-block + 80x64 HD RGBA).
        let g0 = render_google_corner_logo(true, 0);
        let g1 = render_google_corner_logo(true, 1);
        let g_idle = render_google_corner_logo(false, 0);
        assert_ne!(g0, g1, "active Google chibi creature animates");
        assert_ne!(g0, g_idle, "idle Google chibi creature uses sleeping pose");
        let g_colors: Vec<Color> = g0
            .iter()
            .flat_map(|row| row.iter())
            .flat_map(|g| [g.fg, g.bg].into_iter().flatten())
            .collect();
        assert!(g_colors.contains(&HORN_IVORY), "horns in HORN_IVORY");
        assert!(
            g_colors.contains(&GOOGLE_CREATURE_PALETTE.body),
            "body in Google blue"
        );
        assert!(
            g_idle
                .iter()
                .flat_map(|r| r.iter())
                .all(|g| g.ch != 'z' && g.ch != 'Z'),
            "idle Google chibi must not bake a duplicate static z"
        );

        let gh0 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerGoogleWorking0,
            palette: PaletteKey::Google,
        });
        let gh1 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerGoogleWorking1,
            palette: PaletteKey::Google,
        });
        let ghi = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerGoogleIdle,
            palette: PaletteKey::Google,
        });
        assert_eq!((gh0.width, gh0.height), (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT));
        assert_ne!(gh0.rgba, gh1.rgba);
        assert_ne!(gh0.rgba, ghi.rgba);
        assert_eq!(hd_pixel_at(&gh0, 0, 0), [0, 0, 0, 0]);
        assert_eq!(hd_pixel_at(&gh0, 4, 0), color_to_rgba(HORN_IVORY, 0xFF));
        assert_eq!(hd_pixel_at(&gh0, 14, 0), color_to_rgba(HORN_IVORY, 0xFF));
        assert_eq!(hd_pixel_at(&gh0, 5, 7), EYE_GLINT_RGBA);
        assert_eq!(hd_pixel_at(&gh0, 4, 9), BLUSH_RGBA);
        assert_eq!(hd_pixel_at(&ghi, 5, 8), color_to_rgba(EYE_DARK, 0xFF));
        assert_ne!(hd_pixel_at(&ghi, 5, 7), EYE_GLINT_RGBA);

        // 2) Claude Chibi Octopus C-B (active 0/1 + idle, half-block + 80x64 HD RGBA).
        let c0 = render_claude_corner_logo(true, 0);
        let c1 = render_claude_corner_logo(true, 1);
        let c_idle = render_claude_corner_logo(false, 0);
        assert_ne!(c0, c1, "awake Claude chibi octopus animates");
        assert_ne!(c0, c_idle, "idle Claude chibi octopus uses sleeping pose");
        assert!(
            c_idle
                .iter()
                .flat_map(|r| r.iter())
                .all(|g| g.ch != 'z' && g.ch != 'Z'),
            "idle Claude chibi octopus must not bake a duplicate static z"
        );

        let ch0 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerClaudeWorking0,
            palette: PaletteKey::ClaudeLead,
        });
        let ch1 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerClaudeWorking1,
            palette: PaletteKey::ClaudeLead,
        });
        let chi = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerClaudeIdle,
            palette: PaletteKey::ClaudeLead,
        });
        assert_eq!((ch0.width, ch0.height), (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT));
        assert_ne!(ch0.rgba, ch1.rgba);
        assert_ne!(ch0.rgba, chi.rgba);
        assert_ne!(ch0.rgba, gh0.rgba);
        assert_eq!(hd_pixel_at(&ch0, 6, 2), EYE_GLINT_RGBA);
        assert_eq!(hd_pixel_at(&ch0, 5, 6), EYE_GLINT_RGBA);
        assert_eq!(hd_pixel_at(&ch0, 4, 8), BLUSH_RGBA);
        assert_eq!(hd_pixel_at(&chi, 5, 7), color_to_rgba(EYE_DARK, 0xFF));
        assert_ne!(hd_pixel_at(&chi, 5, 6), EYE_GLINT_RGBA);
    }

    #[test]
    fn hd_and_halfblock_monster_sprites_render_horns_animation_z_and_tinted_palettes() {
        let palette = worker_palette("subagent-monster-1");
        let m0 = render_monster(
            MonsterKind::Agent {
                state: AgentState::Running,
                tick: 0,
            },
            palette,
        );
        let m1 = render_monster(
            MonsterKind::Agent {
                state: AgentState::Running,
                tick: 1,
            },
            palette,
        );
        let m_wait = render_monster(
            MonsterKind::Agent {
                state: AgentState::Completed,
                tick: 0,
            },
            palette,
        );
        let m_stop = render_monster(
            MonsterKind::Agent {
                state: AgentState::Interrupted,
                tick: 0,
            },
            palette,
        );

        assert_ne!(m0, m1, "awake monster should wave/hop across ticks");
        // Pointed ears on top row (body-colored, distinct from the Google corner creature's ivory horns)
        // and cute ivory fang in the mouth row.
        assert_eq!(m0[0][0].fg, Some(palette.light));
        assert_eq!(m0[0][4].fg, Some(palette.body));
        assert_eq!(m0[1][2].fg, Some(HORN_IVORY));
        assert_ne!(
            render_monster(
                MonsterKind::Agent {
                    state: AgentState::Running,
                    tick: 0,
                },
                GOOGLE_CREATURE_PALETTE,
            ),
            render_google_corner_logo(true, 0),
            "card monster must be visually distinct from the Google corner logo"
        );
        assert!(m0.iter().flatten().all(|g| g.ch != 'z'));
        assert_eq!(m_wait[0][0].ch, 'z');
        assert_eq!(m_wait[0][0].fg, Some(SLEEP_MUTED));
        assert!(m_stop.iter().flatten().all(|g| g.ch != 'z'));

        let mini0 = render_mini_monster(
            MonsterKind::Agent {
                state: AgentState::Running,
                tick: 0,
            },
            palette,
        );
        let mini1 = render_mini_monster(
            MonsterKind::Agent {
                state: AgentState::Running,
                tick: 1,
            },
            palette,
        );
        assert_ne!(mini0, mini1, "mini monster should animate across ticks");
        assert_eq!(mini0[0].fg, Some(palette.light));
        assert_eq!(mini0[1].fg, Some(HORN_IVORY));

        let pk = PaletteKey::for_worker("subagent-monster-1", AgentState::Running);
        let hd0 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::MonsterAgentWorking0,
            palette: pk,
        });
        let hd1 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::MonsterAgentWorking1,
            palette: pk,
        });
        let hdw = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::MonsterAgentWaiting,
            palette: pk,
        });
        let hds = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::MonsterAgentStopped,
            palette: pk,
        });
        let corner_google = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerGoogleWorking0,
            palette: PaletteKey::Google,
        });
        let root_monster = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::MonsterAgentWorking0,
            palette: PaletteKey::Google,
        });
        assert_eq!((hd0.width, hd0.height), (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT));
        assert_ne!(hd0.rgba, hd1.rgba);
        assert_ne!(
            root_monster.rgba, corner_google.rgba,
            "HD card monster must be visually distinct from the Google corner logo"
        );
        // Cute ivory fangs at (8, 10) and (11, 10), glossy eye glint at (7, 7), rosy cheeks at (7, 9).
        assert_eq!(hd_pixel_at(&hd0, 8, 10), color_to_rgba(HORN_IVORY, 0xFF));
        assert_eq!(hd_pixel_at(&hd0, 11, 10), color_to_rgba(HORN_IVORY, 0xFF));
        assert_eq!(hd_pixel_at(&hd0, 7, 7), EYE_GLINT_RGBA);
        assert_eq!(hd_pixel_at(&hd0, 7, 9), BLUSH_RGBA);
        assert_eq!(hd_pixel_at(&hd0, 9, 7), color_to_rgba(palette.body, 0xFF));
        assert_eq!(hd_pixel_at(&hdw, 0, 0), color_to_rgba(SLEEP_MUTED, 0xFF));
        assert_eq!(hd_pixel_at(&hds, 0, 0), [0, 0, 0, 0]);

        for variant in [
            SpriteVariant::MiniMonsterWorking0,
            SpriteVariant::MiniMonsterWorking1,
            SpriteVariant::MiniMonsterWaiting,
            SpriteVariant::MiniMonsterStopped,
        ] {
            let mini = rasterize_sprite_rgba(SpriteKey {
                variant,
                palette: pk,
            });
            assert_eq!(
                (mini.width, mini.height),
                (MINI_PIXEL_SIZE, MINI_PIXEL_SIZE)
            );
            assert!(mini.rgba.iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn hd_and_halfblock_opencode_robot_and_terminal_corner_are_distinct_and_animated() {
        let lead0 = render_robot(
            RobotKind::Lead {
                busy: true,
                tick: 0,
            },
            OPENCODE_LEAD_PALETTE,
        );
        let lead1 = render_robot(
            RobotKind::Lead {
                busy: true,
                tick: 1,
            },
            OPENCODE_LEAD_PALETTE,
        );
        let lead_idle = render_robot(
            RobotKind::Lead {
                busy: false,
                tick: 0,
            },
            OPENCODE_LEAD_PALETTE,
        );
        assert_ne!(lead0, lead1);
        assert_eq!(lead0[0][1].fg, Some(CROWN_BRIGHT));
        assert_eq!(lead_idle[0][0].ch, 'z');

        let corner0 = render_opencode_corner_logo(true, 0);
        let corner1 = render_opencode_corner_logo(true, 1);
        let corner_idle = render_opencode_corner_logo(false, 0);
        assert_ne!(corner0, corner1);
        assert_ne!(corner0, corner_idle);
        assert!(
            corner_idle
                .iter()
                .flatten()
                .all(|g| g.ch != 'z' && g.ch != 'Z')
        );

        let hd_corner = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::CornerOpenCodeWorking0,
            palette: PaletteKey::OpenCodeLead,
        });
        let hd_robot = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::RobotAgentWorking0,
            palette: PaletteKey::OpenCodeLead,
        });
        let hd_robot1 = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::RobotAgentWorking1,
            palette: PaletteKey::OpenCodeLead,
        });
        let hd_lead = rasterize_sprite_rgba(SpriteKey {
            variant: SpriteVariant::RobotLeadWorking0,
            palette: PaletteKey::OpenCodeLead,
        });
        assert_eq!(
            (hd_corner.width, hd_corner.height),
            (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT)
        );
        assert_eq!(
            (hd_robot.width, hd_robot.height),
            (HD_PIXEL_WIDTH, HD_PIXEL_HEIGHT)
        );
        assert_ne!(
            hd_corner.rgba, hd_robot.rgba,
            "OpenCode corner terminal badge must be visually distinct from Robot mascot"
        );
        assert_ne!(hd_robot.rgba, hd_robot1.rgba);
        assert_ne!(hd_robot.rgba, hd_lead.rgba);
        assert_eq!(hd_pixel_at(&hd_lead, 10, 2), CROWN_RUBY_RGBA);

        for variant in [
            SpriteVariant::MiniRobotLead,
            SpriteVariant::MiniRobotWorking0,
            SpriteVariant::MiniRobotWorking1,
            SpriteVariant::MiniRobotWaiting,
            SpriteVariant::MiniRobotStopped,
        ] {
            let mini = rasterize_sprite_rgba(SpriteKey {
                variant,
                palette: PaletteKey::OpenCodeLead,
            });
            assert_eq!(
                (mini.width, mini.height),
                (MINI_PIXEL_SIZE, MINI_PIXEL_SIZE)
            );
            assert!(mini.rgba.iter().any(|&b| b != 0));
        }
    }
}
