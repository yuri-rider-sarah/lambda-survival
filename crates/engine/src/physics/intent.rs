//! What a body wants to do in a step: the movement controls, as the physics sees them.
//!
//! The vertical controls keep both raw states and which was pressed last, because their meaning
//! depends on the body's state: swimming uses whichever was pressed last, while crawling uses
//! both at once (down keeps crawling, up drops off a ledge).

use glam::DVec2;

/// What the body wants to do this step.
#[derive(Copy, Clone, Debug, Default)]
pub struct MoveIntent {
    /// Desired horizontal direction in world space (x east, y north); length ≤ 1.
    pub direction: DVec2,
    /// Up (Space: jump, swim up, drop off a ledge while crawling) and down (Shift: crawl,
    /// dive).
    pub vertical: UpDown,
}

/// A pair of opposing controls: which are held, and which takes priority when both are.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UpDown {
    pub up: bool,
    pub down: bool,
    /// When both are held, whether up was pressed more recently (and so takes priority).
    pub up_last: bool,
}

impl UpDown {
    pub const NEITHER: Self = Self { up: false, down: false, up_last: false };
    pub const UP: Self = Self { up: true, down: false, up_last: true };
    pub const DOWN: Self = Self { up: false, down: true, up_last: false };

    /// Up if up wins (held, and pressed last if down is held too).
    pub fn wants_up(self) -> bool {
        self.up && (!self.down || self.up_last)
    }

    /// Down if down wins (held, and pressed last if up is held too).
    pub fn wants_down(self) -> bool {
        self.down && (!self.up || !self.up_last)
    }

    /// +1 if up wins, -1 if down wins, 0 if neither is held.
    pub fn net(self) -> i8 {
        self.wants_up() as i8 - self.wants_down() as i8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_pressed_wins() {
        assert_eq!(UpDown::NEITHER.net(), 0);
        assert_eq!(UpDown::UP.net(), 1);
        assert_eq!(UpDown::DOWN.net(), -1);
        let both = |up_last| UpDown { up: true, down: true, up_last };
        assert!(both(true).wants_up() && !both(true).wants_down());
        assert!(both(false).wants_down() && !both(false).wants_up());
        // Only one held: `up_last` doesn't matter.
        assert!(UpDown { up_last: false, ..UpDown::UP }.wants_up());
        assert!(UpDown { up_last: true, ..UpDown::DOWN }.wants_down());
    }
}
