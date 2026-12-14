//! Resolved theme (D8): the type the layout consumes, the inherited default (named
//! ANSI colors, from the terminal's own palette) and the **only** conversion from text
//! to color. TOML reading lives in `config` and calls [`color_from_text`]; what
//! drawing paints has already come out of it, so validating and drawing do not diverge.

use monitor_domain::{SessionColor, SessionPlatform};
use ratatui::style::Color;

/// Model family: what the color of the node, the log and the legend stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    Opus,
    Sonnet,
    Haiku,
    GeminiPro,
    GeminiFlash,
    Gemini,
    Unknown,
}

impl Family {
    /// The family comes from the model identifier; missing or strange is unknown.
    pub fn from_model(model: Option<&str>) -> Self {
        let Some(m) = model else {
            return Self::Unknown;
        };
        let m = m.to_ascii_lowercase();
        if m.contains("opus") {
            Self::Opus
        } else if m.contains("sonnet") {
            Self::Sonnet
        } else if m.contains("haiku") {
            Self::Haiku
        } else if m.contains("gemini") {
            if m.contains("pro") || m.contains("neon") || m.contains("ultra") {
                Self::GeminiPro
            } else if m.contains("flash") || m.contains("hydrogen") || m.contains("lite") {
                Self::GeminiFlash
            } else {
                Self::Gemini
            }
        } else {
            Self::Unknown
        }
    }
}

/// Color role: the layout says **what** the element is; the theme says the color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Family(Family),
    /// Motion indication for whoever is running.
    Running,
    /// Connector tip.
    Arrow,
    /// Done state (footer count).
    Done,
    /// Error state: interrupted agent.
    Error,
    /// Outer outline, log ruler and the other outline strokes.
    Border,
    /// Main session box and the text inside it.
    Session,
    /// Filled effort bar.
    Effort,
    /// Secondary: log time, empty `▯`, unknown value, passthrough node.
    Dim,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub text: Color,
    pub background: Color,
    pub border: Color,
    pub opus: Color,
    pub sonnet: Color,
    pub haiku: Color,
    pub gemini_pro: Color,
    pub gemini_flash: Color,
    pub gemini: Color,
    pub unknown: Color,
    pub running: Color,
    pub arrow: Color,
    pub done: Color,
    pub error: Color,
    pub session: Color,
    pub effort: Color,
    pub dim: Color,
    /// Background of the title and status bars: the only exception where the default
    /// imposes a background (ANSI 0, the terminal palette's black, usually darker
    /// than the window background). Whoever wants an exact shade declares `bar_background`
    /// in the TOML, which accepts hexadecimal (e.g. `#232330`).
    pub bar_background: Color,
    /// Title bar background when observing a Claude Code session (named ANSI by default).
    pub bar_claude: Color,
    /// Title bar background when observing an Antigravity / Gemini session (named ANSI by default).
    pub bar_antigravity: Color,
    /// Title bar background when observing an OpenCode session (named ANSI by default).
    pub bar_opencode: Color,
    /// Title bar background when observing a Codex CLI session (named ANSI by default).
    pub bar_codex: Color,
    /// Foreground of the text over the bar (light, never `Reset`).
    pub bar_text: Color,
}

impl Theme {
    /// Background and foreground colors of the top title bar for `platform`.
    /// When the platform is known, uses its distinct named ANSI strip with high-contrast
    /// black text (unless the user customized `bar_text`).
    pub fn title_bar_colors(&self, platform: Option<SessionPlatform>) -> (Color, Color) {
        let fg_for_colored = if self.bar_text == Self::default().bar_text {
            Color::Black
        } else {
            self.bar_text
        };
        match platform {
            Some(SessionPlatform::ClaudeCode) => (self.bar_claude, fg_for_colored),
            Some(SessionPlatform::Antigravity) => (self.bar_antigravity, fg_for_colored),
            Some(SessionPlatform::OpenCode) => (self.bar_opencode, fg_for_colored),
            Some(SessionPlatform::Codex) => (self.bar_codex, fg_for_colored),
            None => (self.bar_background, self.bar_text),
        }
    }
    pub fn color(&self, role: Role) -> Color {
        match role {
            Role::Family(Family::Opus) => self.opus,
            Role::Family(Family::Sonnet) => self.sonnet,
            Role::Family(Family::Haiku) => self.haiku,
            Role::Family(Family::GeminiPro) => self.gemini_pro,
            Role::Family(Family::GeminiFlash) => self.gemini_flash,
            Role::Family(Family::Gemini) => self.gemini,
            Role::Family(Family::Unknown) => self.unknown,
            Role::Running => self.running,
            Role::Arrow => self.arrow,
            Role::Done => self.done,
            Role::Error => self.error,
            Role::Border => self.border,
            Role::Session => self.session,
            Role::Effort => self.effort,
            Role::Dim => self.dim,
        }
    }
}

/// Default inherited from the terminal: foreground and background `Reset` (the terminal decides) and the
/// roles with meaning in **named** ANSI colors, which the terminal paints with the
/// palette the user configured. No `Indexed` and no `Rgb`: no color of
/// its own is imposed. Family: opus magenta, sonnet yellow, haiku blue (as in the
/// reference panel); unknown in cyan, outside the three. Running light blue
/// (the spinner), error red. Outline and ruler green, session box magenta,
/// effort bar red. Arrow, done and dim in dark gray,
/// legible on a light or dark background (white would vanish on light).
impl Default for Theme {
    fn default() -> Self {
        Self {
            text: Color::Reset,
            background: Color::Reset,
            border: Color::Green,
            opus: Color::Magenta,
            sonnet: Color::Yellow,
            haiku: Color::Blue,
            gemini_pro: Color::Magenta,
            gemini_flash: Color::Yellow,
            gemini: Color::Blue,
            unknown: Color::Cyan,
            running: Color::LightBlue,
            arrow: Color::DarkGray,
            done: Color::DarkGray,
            error: Color::Red,
            session: Color::Magenta,
            effort: Color::Red,
            dim: Color::DarkGray,
            bar_background: Color::Black,
            bar_claude: Color::Magenta,
            bar_antigravity: Color::Blue,
            bar_opencode: Color::Green,
            bar_codex: Color::Cyan,
            bar_text: Color::Gray,
        }
    }
}

/// Converts the text of a color into a [`Color`]; `None` if it is not a color.
///
/// It is the program's only color vocabulary (finding 15). Accepts, without
/// distinguishing case and ignoring spaces at the ends: the names of the
/// sixteen terminal colors (with optional `-`, `_` or space in
/// `light red`/`dark gray`), `reset` and hexadecimal `#rgb` or `#rrggbb`. A bare
/// number (indexed color) is not accepted.
pub fn color_from_text(text: &str) -> Option<Color> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix('#') {
        return hex_color(hex);
    }
    let name: String = t
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | ' '))
        .collect::<String>()
        .to_ascii_lowercase();
    Some(match name.as_str() {
        "reset" => Color::Reset,
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" => Color::DarkGray,
        "lightred" => Color::LightRed,
        "lightgreen" => Color::LightGreen,
        "lightyellow" => Color::LightYellow,
        "lightblue" => Color::LightBlue,
        "lightmagenta" => Color::LightMagenta,
        "lightcyan" => Color::LightCyan,
        "white" => Color::White,
        _ => return None,
    })
}

fn hex_color(hex: &str) -> Option<Color> {
    if !hex.is_ascii() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |s: &str| u8::from_str_radix(s, 16).ok();
    match hex.len() {
        3 => {
            // `#abc` equals `#aabbcc`: each digit is repeated.
            let d = |i: usize| channel(&hex[i..=i]).map(|v| v * 17);
            Some(Color::Rgb(d(0)?, d(1)?, d(2)?))
        }
        6 => Some(Color::Rgb(
            channel(&hex[0..2])?,
            channel(&hex[2..4])?,
            channel(&hex[4..6])?,
        )),
        _ => None,
    }
}

/// Outline color. Precedence: session color chosen with `/color` > outline
/// color of the `theme` (already resolved: configuration, or the default if not declared).
///
/// `default` (explicit reset), "never chose" (`None`) and an unknown name
/// fall back to the `theme`; unknown is not an error.
pub fn outline_color(theme: &Theme, session_color: Option<&SessionColor>) -> Color {
    session_color
        .and_then(rgb_of_session_color)
        .unwrap_or_else(|| theme.color(Role::Border))
}

/// Does the color paint the outline by itself? `default` and an unknown name do not:
/// they fall back to the theme (see [`outline_color`]). It is what the status bar reads
/// to say `color <name> (theme)` instead of promising a color that is not on the screen.
pub fn paints_outline(color: &SessionColor) -> bool {
    rgb_of_session_color(color).is_some()
}

/// Claude Code values (`dark`/`light` themes). `default` and unknown have
/// no color of their own: `None`, and the caller uses the theme.
fn rgb_of_session_color(color: &SessionColor) -> Option<Color> {
    let (r, g, b) = match color {
        SessionColor::Red => (0xDC, 0x26, 0x26),
        SessionColor::Blue => (0x6A, 0x9B, 0xCC),
        SessionColor::Green => (0x16, 0xA3, 0x4A),
        SessionColor::Yellow => (0xCA, 0x8A, 0x04),
        SessionColor::Purple => (0x82, 0x7D, 0xBD),
        SessionColor::Orange => (0xD9, 0x77, 0x57),
        SessionColor::Pink => (0xC4, 0x66, 0x86),
        SessionColor::Cyan => (0x08, 0x91, 0xB2),
        SessionColor::Default | SessionColor::Unknown(_) => return None,
    };
    Some(Color::Rgb(r, g, b))
}

#[cfg(test)]
mod session_color_tests {
    use super::*;

    fn configured() -> Theme {
        Theme {
            border: Color::Rgb(1, 2, 3),
            ..Theme::default()
        }
    }

    #[test]
    fn outline_color_table() {
        use SessionColor::*;
        let rgb = |r, g, b| Some(Color::Rgb(r, g, b));
        let cases = [
            ("red", Some(Red), rgb(0xDC, 0x26, 0x26)),
            ("blue", Some(Blue), rgb(0x6A, 0x9B, 0xCC)),
            ("green", Some(Green), rgb(0x16, 0xA3, 0x4A)),
            ("yellow", Some(Yellow), rgb(0xCA, 0x8A, 0x04)),
            ("purple", Some(Purple), rgb(0x82, 0x7D, 0xBD)),
            ("orange", Some(Orange), rgb(0xD9, 0x77, 0x57)),
            ("pink", Some(Pink), rgb(0xC4, 0x66, 0x86)),
            ("cyan", Some(Cyan), rgb(0x08, 0x91, 0xB2)),
            // Below: falls back to the theme (None = theme value).
            ("default", Some(Default), None),
            ("unknown", Some(Unknown("chartreuse".into())), None),
            ("missing", None, None),
        ];
        for (name, color, expected) in cases {
            for theme in [Theme::default(), configured()] {
                let wanted = expected.unwrap_or(theme.border);
                assert_eq!(outline_color(&theme, color.as_ref()), wanted, "{name}");
            }
        }
    }

    #[test]
    fn session_color_beats_the_configured_outline() {
        let theme = configured();
        assert_ne!(
            outline_color(&theme, Some(&SessionColor::Pink)),
            theme.border
        );
        assert_eq!(
            outline_color(&theme, Some(&SessionColor::Default)),
            theme.border
        );
        assert_eq!(outline_color(&theme, None), Color::Rgb(1, 2, 3));
        assert_eq!(outline_color(&Theme::default(), None), Color::Green);
    }
}
