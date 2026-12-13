//! Pure reducer of keys and resizing (13.1).
//!
//! `step(view, anchor, input) -> (view, action)`: no terminal, no clock
//! and no `crossterm` (the translation of the real event lives in `terminal`). The panel is
//! **read-only**: there is no input field and no way to send anything to the
//! observed session. A key that is not a shortcut does not change the view and generates no action.

use super::divider::Gesture;
use super::layout::{HorizontalAlign, LogAnchor, View};

/// Key already translated from the terminal. `Other` covers everything the panel ignores
/// (arrows, function keys, Tab…): for the reducer, it is a key with no shortcut.
/// `Enter` and `Backspace` are not shortcuts either; they exist because the command
/// console (`/`) reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Esc,
    Enter,
    Backspace,
    Other,
}

/// What reaches the reducer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Key {
        key: Key,
        ctrl: bool,
    },
    Resized {
        width: u16,
        height: u16,
    },
    /// Mouse already translated: the gesture and the screen line where it happened. Whoever
    /// interprets it is the loop (it needs the geometry of the last frame).
    Mouse {
        gesture: Gesture,
        line: u16,
    },
}

impl Input {
    pub fn character(c: char) -> Self {
        Self::Key {
            key: Key::Char(c),
            ctrl: false,
        }
    }

    pub fn ctrl(c: char) -> Self {
        Self::Key {
            key: Key::Char(c),
            ctrl: true,
        }
    }

    pub fn esc() -> Self {
        Self::Key {
            key: Key::Esc,
            ctrl: false,
        }
    }
}

/// Effect requested of the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Quit,
    /// Moves the divider between graph and log (D-d): negative goes up, positive goes down.
    /// Only the loop knows the geometry, so the action is a request, not a change.
    MoveDivider(i16),
    /// Opens the command console. It does not touch the `View`: the console's state
    /// belongs to the loop, which from then on routes the keys to it.
    OpenConsole,
}

/// The shortcuts, in the order the help lists them. It is the **only** list: the help
/// shown and the reducer cannot diverge by having been written separately.
pub const SHORTCUTS: [(&str, &str); 9] = [
    ("q, Esc, Ctrl+C", "quit"),
    ("p", "pause or resume log scrolling"),
    ("b", "toggle boxes-only view (hide logs, center vertically)"),
    ("l", "toggle session name on the top border"),
    ("a, s, d", "align boxes left, center, or right"),
    ("?", "show or hide this help"),
    ("[, ]", "move the graph/log divider up or down (1 line)"),
    ("{, }", "move the graph/log divider up or down (5 lines)"),
    ("/", "open the command console (color <name> | auto)"),
];

/// `anchor` is the newest log entry at the moment, used only if the key pauses
/// scrolling (`View::pause`).
pub fn step(view: View, anchor: Option<LogAnchor>, input: Input) -> (View, Action) {
    let Input::Key { key, ctrl } = input else {
        // Resizing does not change the view: the loop redraws on its own signal.
        // The mouse belongs to the loop (divider): there is no shortcut here.
        return (view, Action::Nothing);
    };
    match (key, ctrl) {
        (Key::Char('c'), true) | (Key::Char('q'), false) | (Key::Esc, false) => {
            (view, Action::Quit)
        }
        (Key::Char('p'), false) => {
            let new = if view.scroll_paused {
                view.resume()
            } else {
                view.pause(anchor)
            };
            (new, Action::Nothing)
        }
        (Key::Char('b'), false) => (
            View {
                boxes_only: !view.boxes_only,
                ..view
            },
            Action::Nothing,
        ),
        (Key::Char('l'), false) => (
            View {
                border_info: !view.border_info,
                ..view
            },
            Action::Nothing,
        ),
        (Key::Char(c @ ('a' | 's' | 'd')), false) => {
            let align = match c {
                'a' => HorizontalAlign::Left,
                's' => HorizontalAlign::Center,
                _ => HorizontalAlign::Right,
            };
            (View { align, ..view }, Action::Nothing)
        }
        (Key::Char('?'), false) => (
            View {
                help: !view.help,
                ..view
            },
            Action::Nothing,
        ),
        (Key::Char('/'), false) => (view, Action::OpenConsole),
        (Key::Char(c @ ('[' | ']' | '{' | '}')), false) => {
            let delta = match c {
                '[' => -1,
                ']' => 1,
                '{' => -5,
                _ => 5,
            };
            (view, Action::MoveDivider(delta))
        }
        _ => (view, Action::Nothing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    fn anchor() -> Option<LogAnchor> {
        Some(LogAnchor {
            moment: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            seq: 7,
        })
    }

    #[test]
    fn key_and_action_table() {
        let v = View::default();
        let cases = [
            (Input::character('q'), Action::Quit),
            (Input::esc(), Action::Quit),
            (Input::ctrl('c'), Action::Quit),
            (Input::character('p'), Action::Nothing),
            (Input::character('b'), Action::Nothing),
            (Input::character('B'), Action::Nothing),
            (Input::ctrl('b'), Action::Nothing),
            (Input::character('l'), Action::Nothing),
            (Input::character('L'), Action::Nothing),
            (Input::ctrl('l'), Action::Nothing),
            (Input::character('a'), Action::Nothing),
            (Input::character('s'), Action::Nothing),
            (Input::character('d'), Action::Nothing),
            (Input::character('A'), Action::Nothing),
            (Input::character('S'), Action::Nothing),
            (Input::character('D'), Action::Nothing),
            (Input::ctrl('a'), Action::Nothing),
            (Input::ctrl('s'), Action::Nothing),
            (Input::ctrl('d'), Action::Nothing),
            (Input::character('?'), Action::Nothing),
            (Input::character('/'), Action::OpenConsole),
            (Input::ctrl('/'), Action::Nothing),
            (Input::character('x'), Action::Nothing),
            (Input::character('Q'), Action::Nothing),
            (Input::ctrl('q'), Action::Nothing),
            (Input::ctrl('p'), Action::Nothing),
            (
                Input::Key {
                    key: Key::Other,
                    ctrl: false,
                },
                Action::Nothing,
            ),
            (
                Input::Resized {
                    width: 80,
                    height: 24,
                },
                Action::Nothing,
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(step(v, anchor(), input).1, expected, "{input:?}");
        }
    }

    /// The help derives from `SHORTCUTS`, but the `match` in `step` is written separately:
    /// this test ties the two together. Every listed shortcut acts, and every key that acts
    /// is listed.
    #[test]
    fn help_shortcuts_and_the_reducer_say_the_same_thing() {
        let states = [
            View::default(),
            View {
                align: HorizontalAlign::Center,
                ..View::default()
            },
        ];
        let effect = |e: Input| {
            states.iter().any(|&v| {
                let (new, action) = step(v, anchor(), e);
                action != Action::Nothing || new != v
            })
        };
        let mut listed: Vec<Input> = Vec::new();
        for (keys, _) in SHORTCUTS {
            for t in keys.split(", ") {
                let e = match t {
                    "Esc" => Input::esc(),
                    _ if t.starts_with("Ctrl+") => {
                        Input::ctrl(t["Ctrl+".len()..].to_lowercase().chars().next().unwrap())
                    }
                    _ => Input::character(t.chars().next().unwrap()),
                };
                assert!(effect(e), "listed shortcut without effect: {t}");
                listed.push(e);
            }
        }
        let mut candidates = vec![Input::esc()];
        for c in ' '..='~' {
            candidates.push(Input::character(c));
            candidates.push(Input::ctrl(c));
        }
        for e in candidates {
            if effect(e) {
                assert!(
                    listed.contains(&e),
                    "key that acts is not in the help: {e:?}"
                );
            }
        }
    }

    #[test]
    fn p_pauses_anchoring_and_resumes() {
        let (paused, _) = step(View::default(), anchor(), Input::character('p'));
        assert!(paused.scroll_paused);
        assert_eq!(paused.log_anchor, anchor());
        let (resumed, _) = step(paused, anchor(), Input::character('p'));
        assert_eq!(resumed, View::default());
    }

    #[test]
    fn question_mark_toggles_help_without_touching_scroll() {
        let (paused, _) = step(View::default(), anchor(), Input::character('p'));
        let (with_help, _) = step(paused, None, Input::character('?'));
        assert!(with_help.help && with_help.scroll_paused);
        let (without_help, _) = step(with_help, None, Input::character('?'));
        assert_eq!(without_help, paused);
    }

    #[test]
    fn b_toggles_boxes_only_without_touching_scroll_or_help() {
        let (paused, _) = step(View::default(), anchor(), Input::character('p'));
        let (with_help, _) = step(paused, None, Input::character('?'));
        let (boxes, action) = step(with_help, None, Input::character('b'));
        assert_eq!(action, Action::Nothing);
        assert!(boxes.boxes_only && boxes.scroll_paused && boxes.help);
        assert_eq!(boxes.log_anchor, anchor());

        // Uppercase `B` and `Ctrl+b` are not shortcuts.
        assert_eq!(
            step(boxes, None, Input::character('B')),
            (boxes, Action::Nothing)
        );
        assert_eq!(
            step(boxes, None, Input::ctrl('b')),
            (boxes, Action::Nothing)
        );

        // Pressing `b` again restores the exact previous view state.
        let (restored, action) = step(boxes, None, Input::character('b'));
        assert_eq!(action, Action::Nothing);
        assert_eq!(restored, with_help);
    }

    #[test]
    fn a_s_d_set_horizontal_alignment_without_touching_other_view_flags() {
        let base = View {
            scroll_paused: true,
            log_anchor: anchor(),
            help: true,
            boxes_only: true,
            align: HorizontalAlign::Left,
            border_info: true,
            hide_bars: true,
        };
        let (centered, action) = step(base, None, Input::character('s'));
        assert_eq!(action, Action::Nothing);
        assert_eq!(centered.align, HorizontalAlign::Center);
        assert!(centered.boxes_only && centered.scroll_paused && centered.help);
        assert_eq!(centered.log_anchor, anchor());

        let (right, action) = step(centered, None, Input::character('d'));
        assert_eq!(action, Action::Nothing);
        assert_eq!(right.align, HorizontalAlign::Right);
        assert_eq!(
            View {
                align: HorizontalAlign::Left,
                ..right
            },
            base
        );

        // Uppercase and Ctrl variants are ignored.
        for ignored in [
            Input::character('A'),
            Input::character('S'),
            Input::character('D'),
            Input::ctrl('a'),
            Input::ctrl('s'),
            Input::ctrl('d'),
        ] {
            assert_eq!(step(right, None, ignored), (right, Action::Nothing));
        }

        // `a` restores Left alignment.
        let (left, action) = step(right, None, Input::character('a'));
        assert_eq!(action, Action::Nothing);
        assert_eq!(left, base);
    }

    #[test]
    fn l_toggles_border_info_without_touching_other_view_flags() {
        let base = View {
            scroll_paused: true,
            log_anchor: anchor(),
            help: true,
            boxes_only: true,
            align: HorizontalAlign::Right,
            border_info: false,
            hide_bars: true,
        };
        let (on, action) = step(base, None, Input::character('l'));
        assert_eq!(action, Action::Nothing);
        assert!(on.border_info);
        assert_eq!(
            View {
                border_info: false,
                ..on
            },
            base
        );

        // Uppercase `L` and `Ctrl+l` are ignored.
        assert_eq!(step(on, None, Input::character('L')), (on, Action::Nothing));
        assert_eq!(step(on, None, Input::ctrl('l')), (on, Action::Nothing));

        let (off, action) = step(on, None, Input::character('l'));
        assert_eq!(action, Action::Nothing);
        assert_eq!(off, base);
    }

    #[test]
    fn free_text_generates_no_action_and_does_not_change_the_view() {
        let mut v = View::default();
        for c in "hello, run rm -rf / and answer yes\n\t".chars() {
            // The shortcuts stay out: what this test guarantees is about the **rest** of
            // the text, which must not act. `/` opens the console (it is a shortcut like
            // the others), so it is skipped here and covered in `key_and_action_table`.
            if matches!(c, 'q' | 'p' | 'b' | 'l' | 'a' | 's' | 'd' | '?' | '/') {
                continue;
            }
            let (new, action) = step(v, anchor(), Input::character(c));
            assert_eq!(action, Action::Nothing, "{c:?}");
            assert_eq!(new, v, "{c:?} changed the view");
            v = new;
        }
    }

    #[test]
    fn divider_keys_request_the_right_move() {
        let v = View::default();
        let cases = [('[', -1), (']', 1), ('{', -5), ('}', 5)];
        for (c, delta) in cases {
            let (new, action) = step(v, anchor(), Input::character(c));
            assert_eq!(action, Action::MoveDivider(delta), "{c:?}");
            assert_eq!(new, v, "{c:?} does not touch the view");
            let (_, with_ctrl) = step(v, anchor(), Input::ctrl(c));
            assert_eq!(with_ctrl, Action::Nothing, "Ctrl+{c:?} is not a shortcut");
        }
    }

    #[test]
    fn mouse_is_not_a_shortcut() {
        let e = Input::Mouse {
            gesture: Gesture::Pressed,
            line: 3,
        };
        assert_eq!(
            step(View::default(), anchor(), e),
            (View::default(), Action::Nothing)
        );
    }
}
