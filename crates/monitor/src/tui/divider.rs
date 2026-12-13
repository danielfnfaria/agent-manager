//! Draggable divider between the graph and the log (pure geometry).
//!
//! No clock, no I/O and no terminal: everything is a function of numbers, so it can be
//! tested in a table. The divider is the dotted ruler that opens the log
//! region; moving the divider means changing the height of the **graph** region (D-b), and the
//! log gets the rest. Both regions have a minimum height.
//!
//! The **chosen** height is stored as the user asked for it and is never
//! re-clamped in the state: the clamping against the minimums happens only in [`heights`],
//! on every frame, against the space of the moment (D-c). So shrinking the window
//! and going back to the size gives the adjustment back, instead of losing it. The height is not
//! proportional: what the user chose in lines stays in lines.
//!
//! How many nodes fit is **not** computed here: the effective height goes to the
//! graph positioner, which degrades by real positioning.

use super::frame::{Frame, Region};
use super::layout::LOG_FLOOR;

/// Minimums of the two regions. Below that the divider does not go — and, if the space
/// does not hold both minimums, it steps aside and the layout's degradation rules
/// apply (the graph gets the first line, the log the floor), instead of
/// the divider creating a new small-screen case.
///
/// `min_log` is **derived** from [`LOG_FLOOR`], not chosen separately: the layout only
/// draws the ruler with `log_h > LOG_FLOOR`, so a smaller minimum would let the
/// user drag to a point where the mouse handle itself disappears from the
/// screen — dragged down and no way left to drag back. Tying the
/// two together here keeps the handle from getting lost if the floor ever changes.
pub const LIMITS: Limits = Limits {
    min_graph: 3,
    min_log: LOG_FLOOR + 1,
};

/// The handle invariant, checked by the **compiler**: if `min_log` stops
/// exceeding the floor, the build breaks here instead of the user finding out by dragging.
/// It does not fit in a test — with both being constants, the `assert!` would vanish under
/// optimization and prove nothing (the lint flags exactly that).
const _: () = assert!(LIMITS.min_log > LOG_FLOOR);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub min_graph: u16,
    pub min_log: u16,
}

/// Effective height of the two regions; `graph + log` is always the available space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heights {
    pub graph: u16,
    pub log: u16,
}

/// Clamps the requested graph height against the minimums. With `available` smaller
/// than the sum of the minimums, the graph keeps its minimum (like the layout, which gives
/// the first line to the tree) and the log gets whatever is left.
pub fn heights(available: u16, requested: u16, limits: Limits) -> Heights {
    let ceiling = available.saturating_sub(limits.min_log);
    let graph = requested.min(ceiling).max(limits.min_graph).min(available);
    Heights {
        graph,
        log: available - graph,
    }
}

/// What the loop knows about the last drawn frame: where the graph and the log are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub graph_y: u16,
    pub graph_h: u16,
    pub log_h: u16,
}

impl Geometry {
    pub fn from_frame(q: &Frame) -> Option<Self> {
        let graph = q.blocks.iter().find(|b| b.region == Region::Graph)?;
        let log = q.blocks.iter().find(|b| b.region == Region::Log)?;
        if log.area.height == 0 {
            return None;
        }
        Some(Self {
            graph_y: graph.area.y,
            graph_h: graph.area.height,
            log_h: log.area.height,
        })
    }

    /// Space the two regions share.
    pub fn available(&self) -> u16 {
        self.graph_h + self.log_h
    }

    /// Screen line of the divider: the first of the log.
    pub fn divider_y(&self) -> u16 {
        self.graph_y + self.graph_h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Pressed,
    Dragged,
    Released,
}

/// Divider state: only valid for the current run (D-f).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Divider {
    chosen: Option<u16>,
    dragging: bool,
}

impl Divider {
    /// Graph height the user asked for, unclamped; `None` = never touched.
    pub fn chosen(&self) -> Option<u16> {
        self.chosen
    }

    pub fn dragging(&self) -> bool {
        self.dragging
    }

    /// Cancels an in-progress mouse drag without changing the chosen height
    /// (e.g. when entering boxes-only mode while holding the mouse button).
    pub fn cancel_drag(&mut self) {
        self.dragging = false;
    }

    /// Effective heights for the space of the moment; `None` = never touched, the layout's
    /// automatic calculation applies. Does not change the state.
    pub fn heights(&self, available: u16, limits: Limits) -> Option<Heights> {
        self.chosen.map(|p| heights(available, p, limits))
    }

    /// Moves the divider `delta` lines (negative = up) from the height of the
    /// graph that is on screen. `true` if the effective height changed.
    pub fn move_by(&mut self, delta: i16, geo: Geometry, limits: Limits) -> bool {
        let requested = i32::from(self.effective(geo, limits)) + i32::from(delta);
        self.pin(requested, geo, limits)
    }

    /// Translates a mouse gesture at screen line `line`. `true` if the effective
    /// height changed (it is the only case that asks for a redraw).
    pub fn gesture(&mut self, gesture: Gesture, line: u16, geo: Geometry, limits: Limits) -> bool {
        match gesture {
            Gesture::Pressed => {
                self.dragging = line == geo.divider_y();
                false
            }
            Gesture::Dragged if self.dragging => {
                let requested = i32::from(line) - i32::from(geo.graph_y);
                self.pin(requested, geo, limits)
            }
            Gesture::Dragged => false,
            Gesture::Released => {
                self.dragging = false;
                false
            }
        }
    }

    /// Graph height that applies now: the choice clamped to the current space or,
    /// with no choice, the one on screen. In a burst the frame is still the old one,
    /// so the (already stored) choice is the source, not the screen.
    fn effective(&self, geo: Geometry, limits: Limits) -> u16 {
        self.heights(geo.available(), limits)
            .map_or(geo.graph_h, |a| a.graph)
    }

    /// Stores the choice already clamped to the space of the moment (a drag past the
    /// minimum does not accumulate an "excess" that would reappear later).
    fn pin(&mut self, requested: i32, geo: Geometry, limits: Limits) -> bool {
        let requested = requested.clamp(0, i32::from(u16::MAX)) as u16;
        let new = heights(geo.available(), requested, limits).graph;
        let changed = new != self.effective(geo, limits);
        self.chosen = Some(new);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: Limits = Limits {
        min_graph: 2,
        min_log: 5,
    };

    #[test]
    fn heights_table() {
        // (available, requested, expected graph, expected log)
        let cases = [
            (30, 10, 10, 20), // within the limits
            (30, 0, 2, 28),   // drag past the upper minimum
            (30, 1, 2, 28),   // same, one step from the minimum
            (30, 25, 25, 5),  // touches the lower minimum
            (30, 26, 25, 5),  // past the lower minimum
            (30, 999, 25, 5), // way past
            (6, 3, 2, 4),     // below the sum (7): the graph stays at the minimum
            (3, 3, 2, 1),     // well below the sum
            (1, 10, 1, 0),    // not even the graph minimum fits
            (0, 10, 0, 0),    // nothing
        ];
        for (avail, requested, graph, log) in cases {
            let a = heights(avail, requested, L);
            assert_eq!(
                (a.graph, a.log),
                (graph, log),
                "available {avail}, requested {requested}"
            );
            assert_eq!(a.graph + a.log, avail, "the sum has to add up");
        }
    }

    fn geo(available: u16, graph_h: u16) -> Geometry {
        Geometry {
            graph_y: 2,
            graph_h,
            log_h: available - graph_h,
        }
    }

    /// The classic bug: clamping must not erase the choice. Choose 20 of 40,
    /// shrink the window below the sum of the minimums, grow it again.
    #[test]
    fn chosen_height_is_remembered_after_shrinking_and_growing() {
        let mut d = Divider::default();
        d.move_by(20 - 12, geo(40, 12), L); // graph 12 -> 20
        assert_eq!(d.chosen(), Some(20));
        // (available, expected graph)
        let steps = [(40, 20), (10, 5), (6, 2), (30, 20), (22, 17), (40, 20)];
        for (avail, graph) in steps {
            let a = d.heights(avail, L).expect("there is a choice");
            assert_eq!(a.graph, graph, "available {avail}");
            assert_eq!(d.chosen(), Some(20), "clamping must not rewrite");
        }
    }

    #[test]
    fn drag_past_the_minimums_does_not_accumulate_excess() {
        let mut d = Divider::default();
        let g = geo(30, 10);
        d.gesture(Gesture::Pressed, g.divider_y(), g, L);
        assert!(d.dragging());
        // Way above the upper minimum.
        assert!(d.gesture(Gesture::Dragged, 0, g, L));
        assert_eq!(d.chosen(), Some(2));
        // Back a bit: follows the mouse from the minimum, with no debt.
        let g2 = geo(30, 2);
        assert!(d.gesture(Gesture::Dragged, g2.graph_y + 6, g2, L));
        assert_eq!(d.chosen(), Some(6));
        // Way below the lower minimum.
        let g3 = geo(30, 6);
        assert!(d.gesture(Gesture::Dragged, 500, g3, L));
        assert_eq!(d.chosen(), Some(25));
        // Already touching: more dragging down changes nothing.
        let g4 = geo(30, 25);
        assert!(!d.gesture(Gesture::Dragged, 501, g4, L));
        d.gesture(Gesture::Released, 501, g4, L);
        assert!(!d.dragging());
    }

    /// Two keys in the same burst: the frame on screen is still the old one, and the
    /// second key starts from the first, not from the screen.
    #[test]
    fn two_keys_in_the_same_burst_accumulate_on_the_choice() {
        let mut d = Divider::default();
        let screen = geo(30, 10);
        assert!(d.move_by(1, screen, L));
        assert!(d.move_by(1, screen, L));
        assert_eq!(d.chosen(), Some(12));
    }

    /// The guard comes with the control in the same test: the identical drag moves
    /// when the button went down on the ruler, and does not move when it went down one line
    /// below it. Without the control, a divider that ignored every gesture
    /// would pass through the negative half.
    #[test]
    fn only_whoever_pressed_the_divider_drags() {
        let g = geo(30, 10);
        let mut on_ruler = Divider::default();
        on_ruler.gesture(Gesture::Pressed, g.divider_y(), g, L);
        assert!(on_ruler.dragging(), "control: pressed on the ruler");
        assert!(
            on_ruler.gesture(Gesture::Dragged, 5, g, L),
            "control: the drag of whoever pressed on the ruler has to move"
        );
        assert_eq!(on_ruler.chosen(), Some(5 - g.graph_y));

        let mut outside = Divider::default();
        outside.gesture(Gesture::Pressed, g.divider_y() + 1, g, L);
        assert!(!outside.dragging(), "one line below is not the ruler");
        assert!(!outside.gesture(Gesture::Dragged, 5, g, L));
        assert_eq!(outside.chosen(), None);
    }

    #[test]
    fn keyboard_move_clamps_at_the_limits() {
        let mut d = Divider::default();
        assert!(d.move_by(-3, geo(30, 10), L));
        assert_eq!(d.chosen(), Some(7));
        assert!(d.move_by(-100, geo(30, 7), L));
        assert_eq!(d.chosen(), Some(2));
        assert!(!d.move_by(-1, geo(30, 2), L), "already at the minimum");
        assert!(d.move_by(100, geo(30, 2), L));
        assert_eq!(d.chosen(), Some(25));
    }

    #[test]
    fn cancel_drag_clears_dragging_without_losing_chosen_height() {
        let g = geo(30, 10);
        let mut d = Divider::default();
        d.gesture(Gesture::Pressed, g.divider_y(), g, L);
        assert!(d.dragging());
        assert!(d.gesture(Gesture::Dragged, g.graph_y + 8, g, L));
        assert_eq!(d.chosen(), Some(8));
        d.cancel_drag();
        assert!(!d.dragging());
        assert_eq!(d.chosen(), Some(8));
        assert!(!d.gesture(Gesture::Dragged, g.graph_y + 4, g, L));
        assert_eq!(d.chosen(), Some(8));
    }
}
