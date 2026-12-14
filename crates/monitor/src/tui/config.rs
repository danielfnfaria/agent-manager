//! Reading of `config.toml`: theme (8.1 to 8.4) and frame rate (9.1), D8 and D10.
//!
//! The result is always [`Config`] (or the `(Theme, Vec<Warning>)` pair of the
//! theme functions), never `Err`: a missing file is the
//! normal case (no warning); malformed TOML, unreadable file, nonexistent
//! active theme, invalid color and unknown field become a **one-line warning** and
//! whatever could not be applied keeps the terminal color (`Color::Reset`).
//! The environment (`XDG_CONFIG_HOME`, `HOME`) comes in as a parameter.

use super::layout::{HorizontalAlign, View};
use super::theme::{Theme, color_from_text};
use ratatui::style::Color;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Configuration warning: a readable line that identifies the field or the theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub message: String,
}

impl Warning {
    fn new(message: impl AsRef<str>) -> Self {
        Self {
            message: one_line(message.as_ref(), 200),
        }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Reduces to one line (control characters become spaces) and limits the length in characters.
fn one_line(text: &str, max: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.chars().count() <= max {
        cleaned
    } else {
        let mut truncated: String = cleaned.chars().take(max.saturating_sub(1)).collect();
        truncated.push('…');
        truncated
    }
}

/// `<dir>/agent-manager/config.toml`, with `dir` = `xdg` when set **and not
/// empty**, otherwise `<home>/.config`. `None` only if both are missing.
pub fn file_path(xdg: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    let base = match xdg.filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => home?.join(".config"),
    };
    Some(base.join("agent-manager").join("config.toml"))
}

/// Default frame rate, in frames per second (D3). It is what applies when the
/// key is missing or invalid; documented in `--help` (14.1).
pub const DEFAULT_FRAME_RATE: u32 = 4;
/// Rate floor: the spec limits a state change to 1 s, so fewer than 1
/// frame per second would break the animation for no gain.
pub const MIN_FRAME_RATE: u32 = 1;
/// Assumed ceiling (not in the spec): above 30 the animation of a textual
/// indicator gains nothing and the CPU cost grows with the rate (D3, D11).
pub const MAX_FRAME_RATE: u32 = 30;

/// Initial view configuration (`[view]` in `config.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewConfig {
    /// Start in boxes-only mode (`b` toggles). Defaults to `true`.
    pub boxes_only: bool,
    /// Horizontal alignment of the boxes (`a`/`s`/`d`). Defaults to `Left`.
    pub align: HorizontalAlign,
    /// Show session name on the top border when the title bar is hidden (`l` toggles).
    /// Defaults to `true`.
    pub border_info: bool,
    /// Show the top title bar and bottom status bar in log mode (`boxes_only = false`).
    /// Defaults to `false`.
    pub bars: bool,
}

impl Default for ViewConfig {
    fn default() -> Self {
        Self {
            boxes_only: true,
            align: HorizontalAlign::Left,
            border_info: true,
            bars: false,
        }
    }
}

impl ViewConfig {
    /// Builds the initial [`View`] from this configuration.
    pub fn to_view(self) -> View {
        View {
            boxes_only: self.boxes_only,
            align: self.align,
            border_info: self.border_info,
            hide_bars: !self.bars,
            ..View::default()
        }
    }
}

/// Memory integration settings (`[memory]` in `config.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryConfig {
    /// Enable `--memory` by default in `agent-manager launch`. Defaults to `false`.
    pub enabled_by_default: bool,
    /// Optional override path for the memory vault directory.
    pub vault_dir: Option<PathBuf>,
}

/// Everything the configuration file decides.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub theme: Theme,
    /// Animation frames per second, always within `[MIN_FRAME_RATE, MAX_FRAME_RATE]`.
    pub frame_rate: u32,
    /// Initial view settings (`[view]`).
    pub view: ViewConfig,
    /// Memory integration settings (`[memory]`).
    pub memory: MemoryConfig,
    pub warnings: Vec<Warning>,
}

impl Config {
    /// Initial [`View`] resolved from `[view]` (defaults to `boxes_only = true`,
    /// `align = Left`, `border_info = true`).
    pub fn initial_view(&self) -> View {
        self.view.to_view()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            frame_rate: DEFAULT_FRAME_RATE,
            view: ViewConfig::default(),
            memory: MemoryConfig::default(),
            warnings: Vec::new(),
        }
    }
}

/// Top-level keys.
const ROOT_KEYS: [&str; 5] = ["theme", "themes", "frame_rate", "view", "memory"];

/// Keys accepted inside `[view]`.
const VIEW_KEYS: [&str; 4] = ["boxes_only", "align", "border_info", "bars"];

/// Keys accepted inside `[memory]`.
const MEMORY_KEYS: [&str; 2] = ["enabled_by_default", "vault_dir"];

/// Each theme color key, in English, and where it lands in the [`Theme`].
type Field = fn(&mut Theme) -> &mut Color;

const COLORS: [(&str, Field); 23] = [
    ("text", |t| &mut t.text),
    ("background", |t| &mut t.background),
    ("border", |t| &mut t.border),
    ("opus", |t| &mut t.opus),
    ("sonnet", |t| &mut t.sonnet),
    ("haiku", |t| &mut t.haiku),
    ("gemini_pro", |t| &mut t.gemini_pro),
    ("gemini_flash", |t| &mut t.gemini_flash),
    ("gemini", |t| &mut t.gemini),
    ("unknown", |t| &mut t.unknown),
    ("running", |t| &mut t.running),
    ("done", |t| &mut t.done),
    ("error", |t| &mut t.error),
    ("arrow", |t| &mut t.arrow),
    ("session", |t| &mut t.session),
    ("effort", |t| &mut t.effort),
    ("dim", |t| &mut t.dim),
    ("bar_background", |t| &mut t.bar_background),
    ("bar_claude", |t| &mut t.bar_claude),
    ("bar_antigravity", |t| &mut t.bar_antigravity),
    ("bar_opencode", |t| &mut t.bar_opencode),
    ("bar_codex", |t| &mut t.bar_codex),
    ("bar_text", |t| &mut t.bar_text),
];

/// Resolves the theme from the file **text**.
pub fn resolve_theme(content: &str) -> (Theme, Vec<Warning>) {
    let c = resolve(content);
    (c.theme, c.warnings)
}

/// Reads `frame_rate`: an integer from [`MIN_FRAME_RATE`] to [`MAX_FRAME_RATE`]. Anything
/// else (text, zero, negative, fraction, above the ceiling) is ignored with
/// the default and a one-line warning; a missing key is the default, with no warning.
fn read_rate(value: Option<&toml::Value>, warnings: &mut Vec<Warning>) -> u32 {
    let Some(value) = value else {
        return DEFAULT_FRAME_RATE;
    };
    let accepted = match value {
        toml::Value::Integer(n) => u32::try_from(*n)
            .ok()
            .filter(|n| (MIN_FRAME_RATE..=MAX_FRAME_RATE).contains(n)),
        _ => None,
    };
    accepted.unwrap_or_else(|| {
        warnings.push(Warning::new(format!(
            "field frame_rate: value {} ignored (expected integer from {MIN_FRAME_RATE} to {MAX_FRAME_RATE}); using {DEFAULT_FRAME_RATE} frames per second",
            one_line(&value.to_string(), 40)
        )));
        DEFAULT_FRAME_RATE
    })
}

/// Resolves theme, frame rate, view, and memory settings from the file **text**.
pub fn resolve(content: &str) -> Config {
    let mut warnings = Vec::new();
    let root = match content.parse::<toml::Table>() {
        Ok(t) => t,
        Err(e) => {
            let location = e
                .span()
                .map(|s| content[..s.start.min(content.len())].matches('\n').count() + 1)
                .map(|l| format!(" at line {l}"))
                .unwrap_or_default();
            warnings.push(Warning::new(format!(
                "configuration could not be read: invalid TOML{location} ({})",
                e.message()
            )));
            return Config {
                warnings,
                ..Config::default()
            };
        }
    };
    for key in root.keys().filter(|k| !ROOT_KEYS.contains(&k.as_str())) {
        warnings.push(Warning::new(format!("unknown field: {key}")));
    }
    let frame_rate = read_rate(root.get("frame_rate"), &mut warnings);
    let view = read_view(root.get("view"), &mut warnings);
    let memory = read_memory(root.get("memory"), &mut warnings);
    let theme = theme_from_table(&root, &mut warnings);
    Config {
        theme,
        frame_rate,
        view,
        memory,
        warnings,
    }
}

/// Reads `[view]`: `boxes_only` (bool, default `true`), `align` (`left`|`center`|`right`,
/// default `left`), `border_info` (bool, default `true`), and `bars` (bool, default `false`).
/// Invalid types, unknown alignment names, or unknown keys produce a one-line warning and keep defaults.
fn read_view(value: Option<&toml::Value>, warnings: &mut Vec<Warning>) -> ViewConfig {
    let mut cfg = ViewConfig::default();
    let Some(value) = value else {
        return cfg;
    };
    let toml::Value::Table(fields) = value else {
        warnings.push(Warning::new("field view: expected a table"));
        return cfg;
    };
    for (key, val) in fields {
        if !VIEW_KEYS.contains(&key.as_str()) {
            warnings.push(Warning::new(format!(
                "unknown field: view.{}",
                one_line(key, 40)
            )));
            continue;
        }
        match key.as_str() {
            "boxes_only" => match val.as_bool() {
                Some(b) => cfg.boxes_only = b,
                None => warnings.push(Warning::new(format!(
                    "field view.boxes_only: value {} ignored (expected boolean); using true",
                    one_line(&val.to_string(), 40)
                ))),
            },
            "border_info" => match val.as_bool() {
                Some(b) => cfg.border_info = b,
                None => warnings.push(Warning::new(format!(
                    "field view.border_info: value {} ignored (expected boolean); using true",
                    one_line(&val.to_string(), 40)
                ))),
            },
            "bars" => match val.as_bool() {
                Some(b) => cfg.bars = b,
                None => warnings.push(Warning::new(format!(
                    "field view.bars: value {} ignored (expected boolean); using false",
                    one_line(&val.to_string(), 40)
                ))),
            },
            "align" => match val.as_str().and_then(HorizontalAlign::from_name) {
                Some(align) => cfg.align = align,
                None => warnings.push(Warning::new(format!(
                    "field view.align: value {} ignored (expected left, center, or right); using left",
                    one_line(&val.to_string(), 40)
                ))),
            },
            _ => {}
        }
    }
    cfg
}

/// Reads `[memory]`: `enabled_by_default` (bool, default `false`) and `vault_dir`
/// (non-empty string, default `None`).
/// Invalid types, empty paths, or unknown keys produce a one-line warning and keep defaults.
fn read_memory(value: Option<&toml::Value>, warnings: &mut Vec<Warning>) -> MemoryConfig {
    let mut cfg = MemoryConfig::default();
    let Some(value) = value else {
        return cfg;
    };
    let toml::Value::Table(fields) = value else {
        warnings.push(Warning::new("field memory: expected a table"));
        return cfg;
    };
    for (key, val) in fields {
        if !MEMORY_KEYS.contains(&key.as_str()) {
            warnings.push(Warning::new(format!(
                "unknown field: memory.{}",
                one_line(key, 40)
            )));
            continue;
        }
        match key.as_str() {
            "enabled_by_default" => match val.as_bool() {
                Some(b) => cfg.enabled_by_default = b,
                None => warnings.push(Warning::new(format!(
                    "field memory.enabled_by_default: value {} ignored (expected boolean); using false",
                    one_line(&val.to_string(), 40)
                ))),
            },
            "vault_dir" => match val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(path) => cfg.vault_dir = Some(PathBuf::from(path)),
                None => warnings.push(Warning::new(format!(
                    "field memory.vault_dir: value {} ignored (expected non-empty string); using default",
                    one_line(&val.to_string(), 40)
                ))),
            },
            _ => {}
        }
    }
    cfg
}

/// The theme the table declares; whatever could not be applied keeps the terminal's.
fn theme_from_table(root: &toml::Table, warnings: &mut Vec<Warning>) -> Theme {
    let mut theme = Theme::default();
    let active = match root.get("theme") {
        None => None,
        Some(toml::Value::String(name)) => Some(name.as_str()),
        Some(_) => {
            warnings.push(Warning::new("field theme: expected a theme name"));
            None
        }
    };
    let themes = match root.get("themes") {
        None => None,
        Some(toml::Value::Table(t)) => Some(t),
        Some(_) => {
            warnings.push(Warning::new("field themes: expected a table of themes"));
            None
        }
    };
    let Some(name) = active else {
        return theme;
    };
    let Some(declared) = themes.and_then(|t| t.get(name)) else {
        warnings.push(Warning::new(format!(
            "active theme not found: {}",
            one_line(name, 40)
        )));
        return theme;
    };
    let toml::Value::Table(fields) = declared else {
        warnings.push(Warning::new(format!(
            "theme {}: expected a table of colors",
            one_line(name, 40)
        )));
        return theme;
    };
    for (key, value) in fields {
        let path = format!("themes.{}.{}", one_line(name, 40), one_line(key, 40));
        let Some((_, destination)) = COLORS.iter().find(|(c, _)| c == key) else {
            warnings.push(Warning::new(format!("unknown field: {path}")));
            continue;
        };
        match value.as_str().and_then(color_from_text) {
            Some(color) => *destination(&mut theme) = color,
            None => warnings.push(Warning::new(format!(
                "invalid color in {path}: {}",
                one_line(&value.to_string(), 40)
            ))),
        }
    }
    theme
}

/// Reads the file and resolves the configuration. Missing = defaults with no warning.
pub fn load_config(file: &Path) -> Config {
    match fs::read_to_string(file) {
        Ok(content) => resolve(&content),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Config::default(),
        Err(e) => Config {
            warnings: vec![Warning::new(format!(
                "configuration could not be read: {}: {e}",
                file.display()
            ))],
            ..Config::default()
        },
    }
}

/// Reads the file and resolves the theme. Missing = terminal theme with no warning.
pub fn load(file: &Path) -> (Theme, Vec<Warning>) {
    let c = load_config(file);
    (c.theme, c.warnings)
}

/// Locates (through the given environment) and loads the whole configuration.
pub fn config_from_environment(xdg: Option<&str>, home: Option<&Path>) -> Config {
    match file_path(xdg, home) {
        Some(file) => load_config(&file),
        None => Config::default(),
    }
}

/// Locates (through the given environment) and loads the theme.
pub fn load_from_environment(xdg: Option<&str>, home: Option<&Path>) -> (Theme, Vec<Warning>) {
    let c = config_from_environment(xdg, home);
    (c.theme, c.warnings)
}
