//! Reading the keyboard: which actions are held, and in what order they were pressed.
//!
//! Keys map to [`Action`]s through [`BINDINGS`]. [`Controls`] only records actions; what they
//! mean in context (moving up while swimming or flying, say) is up to the code that uses them.
//! It does resolve opposing pairs (forward/back, left/right) the same way everywhere: the one
//! pressed most recently wins, so pressing D while holding A turns right, and releasing D turns
//! back left.

use lambda_core::physics::UpDown;
use winit::keyboard::KeyCode;

/// Something the player can do with a key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Forward,
    Back,
    Left,
    Right,
    /// Jump, swim up, drop off a ledge while crawling, fly up.
    Up,
    /// Crawl, dive, fly down.
    Down,
    /// Faster flight.
    Fast,
    ToggleFlight,
    ReleaseMouse,
}

impl Action {
    const COUNT: usize = Action::ReleaseMouse as usize + 1;
}

/// The key for each action. One key per action.
const BINDINGS: [(KeyCode, Action); Action::COUNT] = [
    (KeyCode::KeyW, Action::Forward),
    (KeyCode::KeyS, Action::Back),
    (KeyCode::KeyA, Action::Left),
    (KeyCode::KeyD, Action::Right),
    (KeyCode::Space, Action::Up),
    (KeyCode::ShiftLeft, Action::Down),
    (KeyCode::ControlLeft, Action::Fast),
    (KeyCode::KeyF, Action::ToggleFlight),
    (KeyCode::Escape, Action::ReleaseMouse),
];

/// The held actions, with the order they were pressed in.
#[derive(Default)]
pub struct Controls {
    /// For each held action, when it was pressed (a count of presses so far).
    pressed_at: [Option<u64>; Action::COUNT],
    presses: u64,
}

impl Controls {
    /// Records a key going down. Returns its action if it wasn't already held (so key repeats
    /// don't count, and don't change the press order).
    pub fn key_down(&mut self, key: KeyCode) -> Option<Action> {
        let action = action_for(key)?;
        let slot = &mut self.pressed_at[action as usize];
        if slot.is_some() {
            return None;
        }
        self.presses += 1;
        *slot = Some(self.presses);
        Some(action)
    }

    pub fn key_up(&mut self, key: KeyCode) {
        if let Some(action) = action_for(key) {
            self.pressed_at[action as usize] = None;
        }
    }

    /// Releases everything (when the window loses focus, its key-up events go elsewhere).
    pub fn release_all(&mut self) {
        self.pressed_at = Default::default();
    }

    pub fn held(&self, action: Action) -> bool {
        self.pressed_at[action as usize].is_some()
    }

    /// Between two opposing actions, the one held and pressed last: 1 for `positive`, -1 for
    /// `negative`, 0 if neither is held.
    pub fn axis(&self, positive: Action, negative: Action) -> f32 {
        match (self.pressed_at[positive as usize], self.pressed_at[negative as usize]) {
            (Some(p), Some(n)) => {
                if p > n {
                    1.0
                } else {
                    -1.0
                }
            }
            (Some(_), None) => 1.0,
            (None, Some(_)) => -1.0,
            (None, None) => 0.0,
        }
    }

    /// Up and down, for code that needs both and which was pressed last.
    pub fn up_down(&self) -> UpDown {
        let (up, down) = (self.pressed_at[Action::Up as usize], self.pressed_at[Action::Down as usize]);
        UpDown { up: up.is_some(), down: down.is_some(), up_last: up > down }
    }
}

fn action_for(key: KeyCode) -> Option<Action> {
    BINDINGS.iter().find(|&&(k, _)| k == key).map(|&(_, action)| action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_is_bound_once() {
        for (i, &(_, action)) in BINDINGS.iter().enumerate() {
            assert_eq!(action as usize, i, "{action:?} out of order");
        }
    }

    #[test]
    fn the_last_pressed_of_opposing_actions_wins() {
        let mut controls = Controls::default();
        let sideways = |c: &Controls| c.axis(Action::Right, Action::Left);
        controls.key_down(KeyCode::KeyW);
        controls.key_down(KeyCode::KeyA);
        assert_eq!(sideways(&controls), -1.0);
        controls.key_down(KeyCode::KeyD);
        assert_eq!(sideways(&controls), 1.0, "D pressed after A");
        // A repeat of A doesn't count as a new press.
        assert_eq!(controls.key_down(KeyCode::KeyA), None);
        assert_eq!(sideways(&controls), 1.0);
        controls.key_up(KeyCode::KeyD);
        assert_eq!(sideways(&controls), -1.0, "back to A");
        controls.key_up(KeyCode::KeyA);
        assert_eq!(sideways(&controls), 0.0);
        assert_eq!(controls.axis(Action::Forward, Action::Back), 1.0);
    }

    #[test]
    fn up_down_keeps_both_and_the_order() {
        let mut controls = Controls::default();
        controls.key_down(KeyCode::ShiftLeft);
        controls.key_down(KeyCode::Space);
        assert_eq!(controls.up_down(), UpDown { up: true, down: true, up_last: true });
        controls.key_up(KeyCode::ShiftLeft);
        controls.key_down(KeyCode::ShiftLeft);
        assert_eq!(controls.up_down(), UpDown { up: true, down: true, up_last: false });
        controls.release_all();
        assert_eq!(controls.up_down(), UpDown::NEITHER);
    }
}
