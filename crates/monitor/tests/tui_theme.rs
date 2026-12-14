//! Tasks 8.x: TOML location and reading, single color, theme resolution,
//! application to the drawing and warning in the interface. No test touches `~/.claude`
//! nor the process environment: the environment comes in as a parameter.

mod common;

use common::synthetic::{self, Spec, Status};
use common::*;
use monitor::tui::config::{
    MemoryConfig, Warning, file_path, load, load_from_environment, resolve, resolve_theme,
};
use monitor::tui::draw::draw;
use monitor::tui::frame::{Frame, Region};
use monitor::tui::layout::{indicator, layout};
use monitor::tui::theme::{Family, Role, Theme, color_from_text};
use monitor_domain::{AgentId, LogEntry, LogKind, Origin};
use proptest::prelude::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use std::fs;
use std::path::{Path, PathBuf};

fn messages(warnings: &[Warning]) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

// ------------------------------------------------------------ 8.1

#[test]
fn file_location_table() {
    let home = Path::new("/home/u");
    let cases: [(&str, Option<&str>, &str); 4] = [
        (
            "defined",
            Some("/x/cfg"),
            "/x/cfg/agent-manager/config.toml",
        ),
        (
            "empty",
            Some(""),
            "/home/u/.config/agent-manager/config.toml",
        ),
        ("absent", None, "/home/u/.config/agent-manager/config.toml"),
        (
            "with trailing slash",
            Some("/x/cfg/"),
            "/x/cfg/agent-manager/config.toml",
        ),
    ];
    for (name, xdg, expected) in cases {
        assert_eq!(
            file_path(xdg, Some(home)).as_deref(),
            Some(Path::new(expected)),
            "{name}"
        );
    }
    assert_eq!(file_path(None, None), None);
    assert!(file_path(Some("/x"), None).is_some());
}

#[test]
fn overridden_config_directory_takes_precedence_over_home() {
    let tmp = TempDir::new();
    let xdg = tmp.path().join("xdg");
    let home = tmp.path().join("home");
    for (base, color) in [
        (xdg.join("agent-manager"), "red"),
        (home.join(".config/agent-manager"), "blue"),
    ] {
        fs::create_dir_all(&base).expect("dir");
        fs::write(
            base.join("config.toml"),
            format!("theme = \"t\"\n[themes.t]\nopus = \"{color}\"\n"),
        )
        .expect("write");
    }
    let (theme, warnings) = load_from_environment(xdg.to_str(), Some(&home));
    assert!(warnings.is_empty());
    assert_eq!(theme.opus, Color::Red, "the XDG_CONFIG_HOME one applies");
    let (theme, _) = load_from_environment(Some(""), Some(&home));
    assert_eq!(theme.opus, Color::Blue, "empty falls back to ~/.config");
}

// ------------------------------------------------------------ 8.2

#[test]
fn text_color_table() {
    let valid = [
        ("red", Color::Red),
        ("Red", Color::Red),
        (" blue ", Color::Blue),
        ("#fff", Color::Rgb(255, 255, 255)),
        ("#FFF", Color::Rgb(255, 255, 255)),
        ("#ffffff", Color::Rgb(255, 255, 255)),
        ("#1a2B3c", Color::Rgb(0x1a, 0x2b, 0x3c)),
        ("#abc", Color::Rgb(0xaa, 0xbb, 0xcc)),
        ("Light Red", Color::LightRed),
        ("dark-gray", Color::DarkGray),
        ("reset", Color::Reset),
    ];
    for (text, color) in valid {
        assert_eq!(color_from_text(text), Some(color), "{text:?}");
    }
    for text in [
        "banana", "", "#ff", "#ggg", "#fffff", "#", "42", "🎨", "#ff🎨", "re d x", "#fff ff",
    ] {
        assert_eq!(color_from_text(text), None, "{text:?}");
    }
}

proptest! {
    #[test]
    fn no_string_crashes_the_color_conversion(s in any::<String>()) {
        let _ = color_from_text(&s);
    }

    #[test]
    fn no_text_crashes_the_theme_resolution(s in any::<String>()) {
        let (_, warnings) = resolve_theme(&s);
        for a in warnings {
            prop_assert!(!a.message.contains('\n'));
        }
    }
}

// ------------------------------------------------------------ 8.3

const COMPLETE: &str = r##"
theme = "dark"
frame_rate = 8

[themes.dark]
text = "white"
background = "#000"
border = "dark gray"
opus = "#ff0000"
sonnet = "#00ff00"
haiku = "#0000ff"
gemini_pro = "#aa00aa"
gemini_flash = "#aaaa00"
gemini = "#00aaaa"
unknown = "gray"
running = "yellow"
done = "green"
error = "red"
arrow = "cyan"
session = "#123456"
effort = "light red"
dim = "black"
bar_background = "#101010"
bar_claude = "#d97757"
bar_antigravity = "#1a73e8"
bar_opencode = "#10b981"
bar_codex = "#06b6d4"
bar_text = "white"
"##;

#[test]
fn complete_theme_uses_exactly_the_declared_colors() {
    let (theme, warnings) = resolve_theme(COMPLETE);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        theme,
        Theme {
            text: Color::White,
            background: Color::Rgb(0, 0, 0),
            border: Color::DarkGray,
            opus: Color::Rgb(255, 0, 0),
            sonnet: Color::Rgb(0, 255, 0),
            haiku: Color::Rgb(0, 0, 255),
            gemini_pro: Color::Rgb(0xaa, 0x00, 0xaa),
            gemini_flash: Color::Rgb(0xaa, 0xaa, 0x00),
            gemini: Color::Rgb(0x00, 0xaa, 0xaa),
            unknown: Color::Gray,
            running: Color::Yellow,
            done: Color::Green,
            error: Color::Red,
            arrow: Color::Cyan,
            session: Color::Rgb(0x12, 0x34, 0x56),
            effort: Color::LightRed,
            dim: Color::Black,
            bar_background: Color::Rgb(16, 16, 16),
            bar_claude: Color::Rgb(0xd9, 0x77, 0x57),
            bar_antigravity: Color::Rgb(0x1a, 0x73, 0xe8),
            bar_opencode: Color::Rgb(0x10, 0xb9, 0x81),
            bar_codex: Color::Rgb(0x06, 0xb6, 0xd4),
            bar_text: Color::White,
        }
    );
}

#[test]
fn partial_theme_only_changes_what_it_declares_and_the_rest_is_reset_background_included() {
    let (theme, warnings) = resolve_theme("theme = \"p\"\n[themes.p]\nhaiku = \"magenta\"\n");
    assert!(warnings.is_empty());
    assert_eq!(
        theme,
        Theme {
            haiku: Color::Magenta,
            ..Theme::default()
        }
    );
    assert_eq!(theme.background, Color::Reset);
}

#[test]
fn without_an_active_theme_or_without_content_it_is_the_terminal_theme_with_no_warning() {
    for text in ["", "[themes.x]\nopus = \"red\"\n", "frame_rate = 4\n"] {
        let (theme, warnings) = resolve_theme(text);
        assert_eq!(theme, Theme::default(), "{text:?}");
        assert!(warnings.is_empty(), "{text:?}: {warnings:?}");
    }
}

#[test]
fn nonexistent_active_theme_warns_with_the_name_and_leaves_everything_reset() {
    let (theme, warnings) = resolve_theme("theme = \"ghost\"\n[themes.other]\nopus = \"red\"\n");
    assert_eq!(theme, Theme::default());
    let m = messages(&warnings);
    assert_eq!(m.len(), 1);
    assert!(m[0].contains("ghost"), "{m:?}");
}

#[test]
fn valid_colors_accepted_and_invalid_one_warns_the_field_and_preserves_the_others() {
    let (theme, warnings) = resolve_theme(
        "theme = \"t\"\n[themes.t]\nopus = \"Red\"\nsonnet = \" blue \"\nhaiku = \"#fff\"\nerror = \"banana\"\ndone = \"green\"\n",
    );
    assert_eq!(theme.opus, Color::Red);
    assert_eq!(theme.sonnet, Color::Blue);
    assert_eq!(theme.haiku, Color::Rgb(255, 255, 255));
    assert_eq!(theme.done, Color::Green, "the theme's other colors stay");
    assert_eq!(
        theme.error,
        Theme::default().error,
        "the invalid one falls back to the terminal default"
    );
    let m = messages(&warnings);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].contains("themes.t.error") && m[0].contains("banana"),
        "{m:?}"
    );
}

#[test]
fn unknown_field_and_non_text_value_become_a_warning() {
    let (theme, warnings) = resolve_theme(
        "extra_color = 1\ntheme = \"t\"\n[themes.t]\nopus = 7\nbrightness = \"red\"\nsonnet = \"red\"\n",
    );
    assert_eq!(theme.sonnet, Color::Red);
    assert_eq!(theme.opus, Theme::default().opus);
    let m = messages(&warnings).join("\n");
    assert!(m.contains("unknown field: extra_color"), "{m}");
    assert!(m.contains("unknown field: themes.t.brightness"), "{m}");
    assert!(m.contains("invalid color in themes.t.opus"), "{m}");
}

#[test]
fn wrong_structure_does_not_crash() {
    for text in [
        "theme = 3\n",
        "theme = \"t\"\nthemes = 3\n",
        "theme = \"t\"\n[themes]\nt = \"red\"\n",
    ] {
        let (theme, warnings) = resolve_theme(text);
        assert_eq!(theme, Theme::default(), "{text:?}");
        assert!(!warnings.is_empty(), "{text:?}");
    }
}

// ------------------------------------------------------------ 8.4

#[test]
fn missing_file_produces_no_warning() {
    let tmp = TempDir::new();
    let (theme, warnings) = load(&tmp.path().join("agent-manager/config.toml"));
    assert_eq!(theme, Theme::default());
    assert!(warnings.is_empty());
}

#[test]
fn malformed_toml_warns_it_cannot_be_read_in_one_line() {
    let tmp = TempDir::new();
    let file = tmp.path().join("config.toml");
    fs::write(&file, "theme = \n[[[ this\nis not toml").expect("write");
    let (theme, warnings) = load(&file);
    assert_eq!(theme, Theme::default());
    let m = messages(&warnings);
    assert_eq!(m.len(), 1);
    assert!(m[0].starts_with("configuration could not be read"), "{m:?}");
    assert!(!m[0].contains('\n'));
}

#[cfg(unix)]
#[test]
fn unreadable_file_warns_and_opens_normally() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: `geteuid` has no precondition or side effect.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: root reads any file");
        return;
    }
    let tmp = TempDir::new();
    let file = tmp.path().join("config.toml");
    fs::write(&file, "theme = \"t\"\n").expect("write");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).expect("chmod");
    let (theme, warnings) = load(&file);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("restore");
    assert_eq!(theme, Theme::default());
    let m = messages(&warnings);
    assert_eq!(m.len(), 1);
    assert!(m[0].starts_with("configuration could not be read"), "{m:?}");
}

// ------------------------------------------------------------ 8.5

fn drawn(q: &Frame) -> Buffer {
    let mut terminal =
        Terminal::new(TestBackend::new(q.width, q.height)).expect("terminal de teste");
    terminal.draw(|f| draw(f, q)).expect("draw");
    terminal.backend().buffer().clone()
}

fn snapshot_with_two_families(theme: Theme) -> monitor::tui::layout::Snapshot {
    let specs = vec![
        Spec {
            state: Status::Live,
            model: Some("claude-opus-5".into()),
            ..Spec::live(None, 0)
        },
        Spec {
            state: Status::Live,
            model: Some("claude-sonnet-4-5".into()),
            ..Spec::live(None, 1)
        },
    ];
    let mut i = synthetic::snapshot(&specs);
    i.theme = theme;
    i.log_entries = (0..2)
        .map(|k| LogEntry {
            timestamp: synthetic::fixed_now(),
            seq: k,
            origin: Origin::Subagent(AgentId::new(synthetic::id(k as usize))),
            kind: LogKind::Result,
            text: format!("work {k}"),
        })
        .collect();
    i
}

#[test]
fn panel_follows_the_terminal_without_imposing_its_own_color_and_the_legend_is_truthful() {
    let q = layout(&snapshot_with_two_families(Theme::default()), 100, 30);
    let buf = drawn(&q);
    let mut used = std::collections::BTreeMap::<String, usize>::new();
    for cell in buf.content() {
        // Background always the terminal's; foreground only `Reset` or named ANSI, never
        // indexed nor RGB (8.5: do not impose own colors).
        // Terminal background, except for the two bars (the only exception, named ANSI).
        assert!(
            matches!(cell.bg, Color::Reset | Color::Black),
            "{:?}",
            cell.symbol()
        );
        assert!(
            !matches!(cell.fg, Color::Indexed(_) | Color::Rgb(..)),
            "{:?}: {:?}",
            cell.symbol(),
            cell.fg
        );
        *used.entry(format!("{:?}", cell.fg)).or_default() += 1;
    }
    println!("8.5 cells per foreground color: {used:?}");
    assert!(used.len() > 1, "the default has real color: {used:?}");
    assert_eq!(q.text, Color::Reset);
    assert_eq!(q.background, Color::Reset);
    // The legend is truthful: the legend square, the node's and the actor in the log
    // use the same color for the same family.
    for (family, color) in [
        (Family::Opus, Color::Magenta),
        (Family::Sonnet, Color::Yellow),
    ] {
        let regions = family_color(&q, &buf, family);
        for r in [Region::Legend, Region::Graph, Region::Log] {
            assert!(
                regions.iter().any(|(rr, c)| *rr == r && *c == color),
                "{family:?} without the same color in {r:?}: {regions:?}"
            );
        }
        assert!(regions.iter().all(|(_, c)| *c == color), "{regions:?}");
    }
}

#[test]
fn default_uses_color_as_structure_border_session_effort_and_dimmed() {
    let mut i = snapshot_with_two_families(Theme::default());
    i.session.effort = Some("high".into());
    let q = layout(&i, 120, 32);
    let buf = drawn(&q);
    let colors_of = |symbol: &str| -> Vec<Color> {
        buf.content()
            .iter()
            .filter(|c| c.symbol() == symbol)
            .map(|c| c.fg)
            .collect()
    };
    // Outer border and dotted ruler: green.
    assert_eq!(buf.content()[0].fg, Color::Green);
    // (the dotted pattern also appears in the connectors, hence `contains`).
    assert!(colors_of("┈").contains(&Color::Green));
    // Session box: the title and the field label, magenta.
    assert!(colors_of("╭").contains(&Color::Magenta));
    assert!(colors_of("m").contains(&Color::Magenta), "session text");
    // Effort: full red, empty dimmed.
    assert_eq!(colors_of("▮"), vec![Color::Red; 3]);
    assert_eq!(colors_of("▯"), vec![Color::DarkGray; 2]);
    // Spinner in light blue.
    assert!(colors_of("⠋").iter().all(|c| *c == Color::LightBlue));
    // Border of the active node in the family color (opus magenta, sonnet yellow), the
    // same as the legend square.
    let corners = colors_of("╯");
    assert!(corners.contains(&Color::Magenta), "{corners:?}");
    assert!(corners.contains(&Color::Yellow), "{corners:?}");
}

/// Foreground colors of the cells of family `f` in each region
/// (legend, graph, log), read from the drawn buffer.
fn family_color(q: &Frame, buf: &Buffer, f: Family) -> Vec<(Region, Color)> {
    q.all_highlights()
        .filter(|d| d.role == Role::Family(f))
        .map(|d| {
            let region = q
                .blocks
                .iter()
                .find(|b| d.y >= b.area.y && d.y < b.area.y + b.area.height)
                .expect("region")
                .region;
            (region, buf[(d.x, d.y)].fg)
        })
        .collect()
}

#[test]
fn active_theme_paints_the_same_family_color_in_graph_log_and_legend() {
    let (theme, warnings) = resolve_theme(COMPLETE);
    assert!(warnings.is_empty());
    let q = layout(&snapshot_with_two_families(theme.clone()), 100, 30);
    let buf = drawn(&q);
    for (f, color) in [(Family::Opus, theme.opus), (Family::Sonnet, theme.sonnet)] {
        let colors = family_color(&q, &buf, f);
        for r in [Region::Legend, Region::Graph, Region::Log] {
            assert!(
                colors.iter().any(|(reg, c)| *reg == r && *c == color),
                "{f:?} without the theme color in {r:?}: {colors:?}"
            );
        }
        assert!(colors.iter().all(|(_, c)| *c == color), "{f:?}: {colors:?}");
    }
    // Theme background and text apply to the whole screen.
    assert_eq!(buf[(0, 0)].bg, Color::Rgb(0, 0, 0));
}

#[test]
fn theme_switch_changes_the_family_color_and_the_legend_keeps_matching() {
    let theme_a = resolve_theme("theme = \"a\"\n[themes.a]\nopus = \"#f00\"\n").0;
    let theme_b = resolve_theme("theme = \"b\"\n[themes.b]\nopus = \"#00f\"\n").0;
    let mut previous = Vec::new();
    for (theme, expected) in [
        (theme_a, Color::Rgb(255, 0, 0)),
        (theme_b, Color::Rgb(0, 0, 255)),
    ] {
        let q = layout(&snapshot_with_two_families(theme), 100, 30);
        let buf = drawn(&q);
        let colors = family_color(&q, &buf, Family::Opus);
        for r in [Region::Legend, Region::Graph, Region::Log] {
            assert!(
                colors.iter().any(|(reg, c)| *reg == r && *c == expected),
                "{r:?}"
            );
        }
        previous.push(expected);
    }
    assert_ne!(previous[0], previous[1]);
}

#[test]
fn without_color_the_drawn_text_is_the_same() {
    let (theme, _) = resolve_theme(COMPLETE);
    let colored = drawn(&layout(&snapshot_with_two_families(theme), 100, 30));
    let pure = drawn(&layout(
        &snapshot_with_two_families(Theme::default()),
        100,
        30,
    ));
    let symbols = |b: &Buffer| {
        b.content()
            .iter()
            .map(|c| c.symbol().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(symbols(&colored), symbols(&pure));
}

// ------------------------------------------------------------ 8.6

#[test]
fn theme_warning_appears_on_one_line_without_removing_log_or_tree() {
    let (theme, warnings) = resolve_theme("theme = \"t\"\n[themes.t]\nopus = \"banana\"\n");
    let i = snapshot_with_two_families(theme)
        .with_config_warnings(warnings.iter().map(ToString::to_string).collect());
    let q = layout(&i, 100, 30);
    let footer = q.block(Region::Footer).expect("footer").lines.clone();
    assert_eq!(footer.len(), 2, "aviso, status: {footer:?}");
    assert!(
        footer[0].starts_with("warning: invalid color in themes.t.opus"),
        "{footer:?}"
    );
    assert!(q.text(Region::Log).contains("work 1"));
    assert_eq!(q.graph.nodes.len(), 2, "the tree continues");
    assert!(footer[1].starts_with("active 2"), "a barra de status segue");
}

#[test]
fn several_warnings_become_the_first_plus_a_counter_that_survives_the_cut() {
    let warnings: Vec<String> = (0..4)
        .map(|k| format!("problem number {k} {}", "x".repeat(200)))
        .collect();
    let i = snapshot_with_two_families(Theme::default()).with_config_warnings(warnings);
    for wide in [30u16, 60, 100] {
        let q = layout(&i, wide, 30);
        let line = q.block(Region::Footer).expect("footer").lines[0].clone();
        assert!(line.ends_with(" (+3 warnings)"), "{wide}: {line}");
        assert!(line.chars().count() <= wide as usize);
    }
}

#[test]
fn without_a_warning_the_footer_gains_no_line() {
    let q = layout(&snapshot_with_two_families(Theme::default()), 100, 30);
    assert_eq!(q.block(Region::Footer).expect("footer").lines.len(), 1);
}

// ------------------------------------------------------------ title and footer bars

#[test]
fn only_the_title_line_and_the_status_line_get_a_background_and_the_text_is_not_reset() {
    let t = Theme::default();
    let q = layout(&snapshot_with_two_families(t.clone()), 100, 30);
    let buf = drawn(&q);
    let width = buf.area.width as usize;
    let lines = buf.area.height as usize;
    // With a border: the title bar is line 1 and the status bar is the second to last.
    let bars = [1, lines - 2];
    for (k, line) in buf.content().chunks(width).enumerate() {
        for (x, c) in line.iter().enumerate() {
            let at_border = k == 0 || k == lines - 1 || x == 0 || x == width - 1;
            // The strip covers the columns inside the border and the breathing room.
            let inside = (2..width - 2).contains(&x);
            if bars.contains(&k) && inside {
                assert_eq!(c.bg, t.bar_background, "({x},{k}) {:?}", c.symbol());
                assert_ne!(c.fg, Color::Reset, "({x},{k}) {:?}", c.symbol());
                assert_ne!(c.fg, c.bg, "({x},{k}) {:?}", c.symbol());
            } else if !bars.contains(&k) || at_border {
                assert_eq!(c.bg, Color::Reset, "({x},{k}) {:?}", c.symbol());
            }
        }
    }
}

// ------------------------------------------------------------ 18.9 connector pulse

/// Positions `(x, y)` of the pulse: bold highlights with the running
/// role (the spinner is not bold).
fn pulses(i: &monitor::tui::layout::Snapshot) -> Vec<(u16, u16)> {
    let q = layout(i, 120, 30);
    q.all_highlights()
        .filter(|d| d.role == Role::Running && d.bold)
        .map(|d| (d.x, d.y))
        .collect()
}

#[test]
fn pulse_moves_through_the_movable_cells_and_returns_to_the_start_at_the_end() {
    let mut i = snapshot_with_two_families(Theme::default());
    i.session.busy = true;
    let em = |t: u64| pulses(&i.clone().with_tick(t));
    let cycle: Vec<_> = (0..3).map(em).collect();
    assert!(
        cycle.iter().any(|p| !p.is_empty()),
        "there is a pulse: {cycle:?}"
    );
    assert!(cycle.windows(2).any(|w| w[0] != w[1]), "the pulse moves");
    for t in 0..3 {
        assert_eq!(em(t), em(t + 3), "back to the start");
    }
    // Never on the exit point nor on the tip: the arrow does not change color.
    for t in 0..6 {
        let i = i.clone().with_tick(t);
        let buf = drawn(&layout(&i, 120, 30));
        for (x, y) in pulses(&i) {
            let s = buf[(x, y)].symbol();
            assert!(s != "•" && s != "▶", "tick {t} at ({x},{y}): {s:?}");
        }
    }
}

/// On a branch line the `┈` dash is the only dotted cell of the gap; the pulse
/// also lights up the trunk of that line, so it walks (two ticks out of three)
/// instead of blinking (one out of three).
#[test]
fn pulse_also_walks_along_the_branch_lines() {
    let mut i = snapshot_with_two_families(Theme::default());
    i.session.busy = true;
    let buf = drawn(&layout(&i.clone().with_tick(0), 120, 30));
    // Branch lines found in the drawing itself, not by where the pulse lands:
    // a branch glyph followed by `┈▶`. This way the failure points at the count of
    // lit ticks, and not at the absence of a scenario.
    let mut branches: Vec<u16> = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width - 2 {
            let g = buf[(x, y)].symbol();
            if ["┬", "├", "└", "┼", "┴", "┌"].contains(&g)
                && buf[(x + 1, y)].symbol() == "┈"
                && buf[(x + 2, y)].symbol() == "▶"
            {
                branches.push(y);
            }
        }
    }
    assert!(!branches.is_empty(), "the scenario has a branch line");
    for y in branches {
        let lit = (0..3)
            .filter(|&t| {
                pulses(&i.clone().with_tick(t))
                    .iter()
                    .any(|&(_, yy)| yy == y)
            })
            .count();
        assert_eq!(lit, 2, "branch line {y}: two ticks out of three");
    }
}

/// Whoever works moves on the screen, be it the session or an agent: with the session
/// idle and a running agent, the glyph inside the node box advances with the
/// tick and the connector pulse walks (the session state is not the node's).
#[test]
fn with_an_idle_session_and_a_live_agent_the_node_glyph_and_the_pulse_advance() {
    let mut i = snapshot_with_two_families(Theme::default());
    i.session.busy = false;
    for t in 0..4 {
        let text = layout(&i.clone().with_tick(t), 120, 30).text(Region::Graph);
        assert!(
            text.contains(indicator(t, true)),
            "tick {t}: the node glyph did not advance\n{text}"
        );
    }
    let em = |t: u64| pulses(&i.clone().with_tick(t));
    let cycle: Vec<_> = (0..3).map(em).collect();
    assert!(
        cycle.iter().any(|p| !p.is_empty()),
        "there is a pulse: {cycle:?}"
    );
    assert!(
        cycle.windows(2).any(|w| w[0] != w[1]),
        "the pulse moves: {cycle:?}"
    );
}

/// With no work at all (idle session and no running agent) nothing moves.
#[test]
fn pulse_stays_still_with_an_idle_session_and_no_live_agent() {
    let specs = vec![Spec {
        state: Status::Done,
        model: Some("claude-opus-5".into()),
        ..Spec::live(None, 0)
    }];
    let mut i = synthetic::snapshot(&specs);
    i.session.busy = false;
    for t in 0..4 {
        assert!(pulses(&i.clone().with_tick(t)).is_empty(), "tick {t}");
    }
}

#[test]
fn completed_agent_connector_does_not_animate() {
    let specs = vec![Spec {
        state: Status::Done,
        model: Some("claude-opus-5".into()),
        ..Spec::live(None, 0)
    }];
    let mut i = synthetic::snapshot(&specs);
    i.session.busy = true;
    for t in 0..4 {
        assert!(pulses(&i.clone().with_tick(t)).is_empty(), "tick {t}");
    }
}

#[test]
fn pulse_only_changes_color_the_frame_text_is_the_same_on_every_tick() {
    let mut i = snapshot_with_two_families(Theme::default());
    i.session.busy = true;
    let graph = |t: u64| {
        let q = layout(&i.clone().with_tick(t), 120, 30);
        q.text(Region::Graph)
    };
    // The running glyph rotates with the tick; the connector does not: compares only the column of the gaps
    // by the number of dashes and arrows.
    let conta = |s: &str| (s.matches('▶').count(), s.matches('┈').count());
    assert_eq!(conta(&graph(0)), conta(&graph(1)));
}

#[test]
fn bar_background_default_is_ansi_black_and_the_theme_can_declare_hexadecimal() {
    assert_eq!(Theme::default().bar_background, Color::Black);
    let (theme, warnings) =
        resolve_theme("theme = \"p\"\n[themes.p]\nbar_background = \"#232330\"\n");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(theme.bar_background, Color::Rgb(0x23, 0x23, 0x30));
    // With this theme, the strip comes out with this RGB.
    let q = layout(&snapshot_with_two_families(theme), 100, 30);
    let buf = drawn(&q);
    let width = buf.area.width as usize;
    assert_eq!(buf.content()[width + 3].bg, Color::Rgb(0x23, 0x23, 0x30));
}

// ------------------------------------------------------------ [memory] config.toml

#[test]
fn config_memory_defaults_when_absent_or_empty() {
    for text in ["", "frame_rate = 4\n", "[memory]\n"] {
        let cfg = resolve(text);
        assert!(cfg.warnings.is_empty(), "{text:?}: {:?}", cfg.warnings);
        assert_eq!(
            cfg.memory,
            MemoryConfig {
                enabled_by_default: false,
                vault_dir: None,
            },
            "{text:?}"
        );
    }
}

#[test]
fn config_memory_valid_values_apply_without_warning() {
    let full = resolve(
        r#"
[memory]
enabled_by_default = true
vault_dir = "/custom/memory/vault"
"#,
    );
    assert!(full.warnings.is_empty(), "{:?}", full.warnings);
    assert_eq!(
        full.memory,
        MemoryConfig {
            enabled_by_default: true,
            vault_dir: Some(PathBuf::from("/custom/memory/vault")),
        }
    );

    let only_enabled = resolve("[memory]\nenabled_by_default = true\n");
    assert!(
        only_enabled.warnings.is_empty(),
        "{:?}",
        only_enabled.warnings
    );
    assert!(only_enabled.memory.enabled_by_default);
    assert_eq!(only_enabled.memory.vault_dir, None);

    let only_vault = resolve("[memory]\nvault_dir = \"/tmp/vault\"\n");
    assert!(only_vault.warnings.is_empty(), "{:?}", only_vault.warnings);
    assert!(!only_vault.memory.enabled_by_default);
    assert_eq!(
        only_vault.memory.vault_dir,
        Some(PathBuf::from("/tmp/vault"))
    );
}

#[test]
fn config_memory_invalid_types_and_empty_vault_dir_warn_and_keep_defaults() {
    let non_table = resolve("memory = true\n");
    assert_eq!(non_table.memory, MemoryConfig::default());
    let m = messages(&non_table.warnings);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(m[0].contains("field memory"), "{m:?}");
    assert!(!m[0].contains('\n'));

    let bad_types = resolve(
        r#"
[memory]
enabled_by_default = "yes"
vault_dir = 42
"#,
    );
    assert_eq!(bad_types.memory, MemoryConfig::default());
    let m = messages(&bad_types.warnings);
    assert_eq!(m.len(), 2, "{m:?}");
    for line in &m {
        assert!(!line.contains('\n'), "one-line warning: {line}");
    }
    let joined = m.join("\n");
    assert!(
        joined.contains("field memory.enabled_by_default"),
        "{joined}"
    );
    assert!(joined.contains("field memory.vault_dir"), "{joined}");

    for empty_val in ["\"\"", "\"   \""] {
        let cfg = resolve(&format!(
            "[memory]\nenabled_by_default = true\nvault_dir = {empty_val}\n"
        ));
        assert!(cfg.memory.enabled_by_default, "valid sibling still applies");
        assert_eq!(cfg.memory.vault_dir, None, "empty vault_dir keeps default");
        let m = messages(&cfg.warnings);
        assert_eq!(m.len(), 1, "{empty_val}: {m:?}");
        assert!(m[0].contains("field memory.vault_dir"), "{m:?}");
        assert!(!m[0].contains('\n'));
    }
}

#[test]
fn config_memory_unknown_keys_warn_and_preserve_valid_fields() {
    let cfg = resolve(
        r#"
[memory]
enabled_by_default = true
vault_dir = "/var/vault"
extra_setting = "ignored"
"#,
    );
    assert_eq!(
        cfg.memory,
        MemoryConfig {
            enabled_by_default: true,
            vault_dir: Some(PathBuf::from("/var/vault")),
        }
    );
    let m = messages(&cfg.warnings);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].contains("unknown field: memory.extra_setting"),
        "{m:?}"
    );
    assert!(!m[0].contains('\n'));
}
