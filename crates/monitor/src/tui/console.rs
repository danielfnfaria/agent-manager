//! Command console (`/`): pure reducer of the typed line.
//!
//! No terminal, no clock and no `crossterm` (the translation of the real event lives in
//! `terminal`): `step(console, key, ctrl) -> (console, effect)`. The panel stays
//! **read-only** — the console commands the panel, never the observed session.
//!
//! Commands:
//! - `color <name> | auto` — overrides the outline color for the current run.
//! - `fit` — re-enables tmux auto-resize (clears manual resize override) and fits the pane.
//! - `follow [on|off]` — toggles or sets live session following (auto-reattach to new conversations).

use super::frame::graphemes_with_width;
use super::keys::Key;
use monitor_domain::SessionColor;

/// Ceiling of the typed line, in graphemes. It is defense against unbounded growth
/// (a key stuck down), not a feature: no command gets anywhere near it.
pub const MAX_INPUT: usize = 80;

/// State of the console. `Closed` is the default: the panel opens without it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Console {
    #[default]
    Closed,
    Open {
        input: String,
        /// Result of the previous attempt (a refused command); any typed key
        /// clears it.
        message: Option<String>,
    },
}

impl Console {
    /// Open and empty, as `/` leaves it.
    pub fn open() -> Self {
        Self::Open {
            input: String::new(),
            message: None,
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open { .. })
    }
}

/// What the console asks of the loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Nothing,
    Quit,
    /// `Some(color)` overrides the session color; `None` goes back to following the
    /// transcript (`color auto`).
    SetColor(Option<SessionColor>),
    /// Re-enables tmux pane auto-resizing (clears manual override) and fits the pane to content.
    Fit,
    /// `Some(true)` enables live session following, `Some(false)` disables it,
    /// and `None` toggles the current state.
    SetFollow(Option<bool>),
}

/// One key over the console. With it closed nothing happens: it is the loop that
/// decides who gets the key (while the console is open there is no shortcut).
pub fn step(console: Console, key: Key, ctrl: bool) -> (Console, Effect) {
    let Console::Open { input, .. } = console else {
        return (Console::Closed, Effect::Nothing);
    };
    match (key, ctrl) {
        // Ctrl+C quits from inside the console too: the user is never trapped in it.
        (Key::Char('c'), true) => (Console::Closed, Effect::Quit),
        // Esc closes and throws away what was typed.
        (Key::Esc, false) => (Console::Closed, Effect::Nothing),
        (Key::Enter, false) => execute(&input),
        // Backspace on the empty line closes, like a shell prompt.
        (Key::Backspace, false) if input.is_empty() => (Console::Closed, Effect::Nothing),
        (Key::Backspace, false) => (typing(without_last_grapheme(&input)), Effect::Nothing),
        (Key::Char(c), false) if !c.is_control() => {
            // Over the ceiling the character is ignored; the line that is there stays.
            let mut text = input;
            if graphemes_with_width(&text).count() < MAX_INPUT {
                text.push(c);
            }
            (typing(text), Effect::Nothing)
        }
        // Any other key (arrows, Ctrl+something) types nothing and only clears the message.
        _ => (typing(input), Effect::Nothing),
    }
}

/// Open with `input` and no message: a typed key answers for itself.
fn typing(input: String) -> Console {
    Console::Open {
        input,
        message: None,
    }
}

/// Open with the result of the refused attempt, keeping what was typed so the
/// user can fix it instead of typing it all again.
fn refused(input: &str, message: String) -> Console {
    Console::Open {
        input: input.to_owned(),
        message: Some(message),
    }
}

/// Removes the last **grapheme**: cutting by byte would break a multi-byte
/// character, and the whole panel measures by grapheme.
fn without_last_grapheme(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let total = graphemes_with_width(input).count();
    for (g, _) in graphemes_with_width(input).take(total.saturating_sub(1)) {
        out.push_str(g);
    }
    out
}

/// Usage of `color`, with the names coming from `SessionColor::NAMES`: a copied
/// literal would go on offering a color that the domain no longer accepts.
fn usage() -> String {
    format!("usage: color <{}> | auto", SessionColor::NAMES.join("|"))
}

/// Runs the typed line, cut into words by whitespace. A command that is not
/// recognized leaves the console **open** with the message: closing it would hide
/// what the panel refused.
fn execute(input: &str) -> (Console, Effect) {
    let mut words = input.split_whitespace();
    let Some(command) = words.next() else {
        // Empty line: closes, like Esc.
        return (Console::Closed, Effect::Nothing);
    };
    match (command, words.next()) {
        // `auto` undoes the override: the outline goes back to following the transcript.
        ("color", Some("auto")) => (Console::Closed, Effect::SetColor(None)),
        ("color", Some(name)) if SessionColor::NAMES.contains(&name) => (
            Console::Closed,
            Effect::SetColor(Some(SessionColor::from_name(name))),
        ),
        // A name outside the list is refused here and never becomes `Unknown`:
        // `Unknown` is for what the transcript brought, not for the user's typo.
        ("color", Some(name)) => (
            refused(input, format!("unknown color: {name}; {}", usage())),
            Effect::Nothing,
        ),
        ("color", None) => (refused(input, usage()), Effect::Nothing),
        ("fit", None) => (Console::Closed, Effect::Fit),
        ("fit", Some(_)) => (refused(input, "usage: fit".to_owned()), Effect::Nothing),
        ("follow", None) => (Console::Closed, Effect::SetFollow(None)),
        ("follow", Some("on")) if words.next().is_none() => {
            (Console::Closed, Effect::SetFollow(Some(true)))
        }
        ("follow", Some("off")) if words.next().is_none() => {
            (Console::Closed, Effect::SetFollow(Some(false)))
        }
        ("follow", _) => (
            refused(input, "usage: follow [on|off]".to_owned()),
            Effect::Nothing,
        ),
        (other, _) => (
            refused(
                input,
                format!(
                    "unknown command: {other}; {} | fit | follow [on|off]",
                    usage()
                ),
            ),
            Effect::Nothing,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(console: Console, text: &str) -> (Console, Effect) {
        let mut state = console;
        let mut effect = Effect::Nothing;
        for c in text.chars() {
            (state, effect) = step(state, Key::Char(c), false);
        }
        (state, effect)
    }

    fn input_of(console: &Console) -> &str {
        match console {
            Console::Open { input, .. } => input,
            Console::Closed => panic!("the console is closed"),
        }
    }

    fn message_of(console: &Console) -> Option<&str> {
        match console {
            Console::Open { message, .. } => message.as_deref(),
            Console::Closed => panic!("the console is closed"),
        }
    }

    #[test]
    fn closed_is_the_default_and_ignores_keys() {
        assert_eq!(Console::default(), Console::Closed);
        assert!(!Console::default().is_open());
        assert_eq!(
            step(Console::Closed, Key::Char('q'), false),
            (Console::Closed, Effect::Nothing)
        );
    }

    #[test]
    fn typing_accumulates_without_shortcuts() {
        let (console, effect) = typed(Console::open(), "q color");
        assert_eq!(input_of(&console), "q color");
        assert_eq!(effect, Effect::Nothing);
    }

    #[test]
    fn exit_keys_table() {
        let open = || typed(Console::open(), "color pink gone").0;
        let cases = [
            ((Key::Esc, false), Effect::Nothing),
            ((Key::Char('c'), true), Effect::Quit),
        ];
        for ((key, ctrl), expected) in cases {
            let (console, effect) = step(open(), key, ctrl);
            assert_eq!(console, Console::Closed, "{key:?} closes");
            assert_eq!(effect, expected, "{key:?}");
        }
        // Empty line: Enter and Backspace close as well.
        for key in [Key::Enter, Key::Backspace] {
            let (console, effect) = step(Console::open(), key, false);
            assert_eq!((console, effect), (Console::Closed, Effect::Nothing));
        }
    }

    #[test]
    fn color_commands_table() {
        let cases: [(&str, Effect); 4] = [
            ("color pink", Effect::SetColor(Some(SessionColor::Pink))),
            ("color green", Effect::SetColor(Some(SessionColor::Green))),
            (
                "color default",
                Effect::SetColor(Some(SessionColor::Default)),
            ),
            ("color auto", Effect::SetColor(None)),
        ];
        for (line, expected) in cases {
            let (console, effect) = step(typed(Console::open(), line).0, Key::Enter, false);
            assert_eq!(effect, expected, "{line}");
            assert_eq!(console, Console::Closed, "{line} closes the console");
        }
    }

    #[test]
    fn refused_commands_keep_the_console_open_with_a_message() {
        let cases = [
            ("color", "usage: color <"),
            ("color chartreuse", "unknown color: chartreuse"),
            ("colour pink", "unknown command: colour"),
        ];
        for (line, beginning) in cases {
            let (console, effect) = step(typed(Console::open(), line).0, Key::Enter, false);
            assert_eq!(effect, Effect::Nothing, "{line} changes nothing");
            assert!(console.is_open(), "{line} keeps the console open");
            let message = message_of(&console).unwrap_or_else(|| panic!("{line} has no message"));
            assert!(message.starts_with(beginning), "{line}: {message}");
            // The usage lists the names of the domain, not a copied literal.
            for name in SessionColor::NAMES {
                assert!(message.contains(name), "{line}: {message} omits {name}");
            }
        }
    }

    #[test]
    fn any_typed_key_clears_the_previous_message() {
        let (console, _) = step(typed(Console::open(), "color").0, Key::Enter, false);
        assert!(message_of(&console).is_some());
        let (console, _) = step(console, Key::Char(' '), false);
        assert_eq!(message_of(&console), None);
        assert_eq!(input_of(&console), "color ");
    }

    #[test]
    fn backspace_removes_one_grapheme_not_one_byte() {
        let (console, _) = typed(Console::open(), "color café!");
        let (console, _) = step(console, Key::Backspace, false);
        assert_eq!(input_of(&console), "color café");
        let (console, _) = step(console, Key::Backspace, false);
        assert_eq!(
            input_of(&console),
            "color caf",
            "the multi-byte é went whole"
        );
    }

    #[test]
    fn fit_command_emits_fit_and_refuses_arguments() {
        let (console, effect) = step(typed(Console::open(), "fit").0, Key::Enter, false);
        assert_eq!(effect, Effect::Fit);
        assert_eq!(console, Console::Closed);

        let (console, effect) = step(typed(Console::open(), "fit extra").0, Key::Enter, false);
        assert_eq!(effect, Effect::Nothing);
        assert!(console.is_open());
        assert_eq!(message_of(&console), Some("usage: fit"));
    }

    #[test]
    fn follow_command_toggles_sets_and_refuses_invalid_arguments() {
        let valid = [
            ("follow", Effect::SetFollow(None)),
            ("follow on", Effect::SetFollow(Some(true))),
            ("follow off", Effect::SetFollow(Some(false))),
        ];
        for (line, expected) in valid {
            let (console, effect) = step(typed(Console::open(), line).0, Key::Enter, false);
            assert_eq!(effect, expected, "{line}");
            assert_eq!(console, Console::Closed, "{line} closes the console");
        }

        for invalid in ["follow maybe", "follow on extra", "follow off extra"] {
            let (console, effect) = step(typed(Console::open(), invalid).0, Key::Enter, false);
            assert_eq!(effect, Effect::Nothing, "{invalid}");
            assert!(console.is_open(), "{invalid} keeps the console open");
            assert_eq!(
                message_of(&console),
                Some("usage: follow [on|off]"),
                "{invalid}"
            );
        }
    }

    #[test]
    fn the_input_stops_at_the_ceiling() {
        let (console, _) = typed(Console::open(), &"á".repeat(MAX_INPUT + 10));
        assert_eq!(
            graphemes_with_width(input_of(&console)).count(),
            MAX_INPUT,
            "the ceiling holds and the line keeps what was typed"
        );
    }
}
