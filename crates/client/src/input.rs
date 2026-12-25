//! Reading the keyboard and mouse buttons: which actions are held, and in what order they were
//! pressed.
//!
//! Keys and buttons map to [`Action`]s through [`BINDINGS`]. [`Controls`] only records actions;
//! what they mean in context (moving up while swimming or flying, say) is up to the code that
//! uses them. It does resolve opposing pairs (forward/back, left/right) the same way everywhere:
//! the one pressed most recently wins, so pressing D while holding A turns right, and releasing D
//! turns back left.

use lambda_engine::physics::UpDown;
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

/// Something the player can do with a key or button.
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
    /// Faster flight; with [`Action::Drop`], drop the whole stack.
    Fast,
    ToggleFlight,
    /// Release the mouse, or close the inventory screen.
    ReleaseMouse,
    /// Break the block aimed at (held).
    Break,
    /// Place the held block against the block aimed at (repeats while held).
    Place,
    /// Open or close the inventory screen.
    Inventory,
    /// Throw away one of the held item.
    Drop,
    /// Hold the item in a hotbar slot.
    Hotbar1,
    Hotbar2,
    Hotbar3,
    Hotbar4,
    Hotbar5,
    Hotbar6,
    Hotbar7,
    Hotbar8,
    Hotbar9,
    /// Hold nothing.
    EmptyHand,
}

impl Action {
    const ALL: [Action; 23] = [
        Action::Forward,
        Action::Back,
        Action::Left,
        Action::Right,
        Action::Up,
        Action::Down,
        Action::Fast,
        Action::ToggleFlight,
        Action::ReleaseMouse,
        Action::Break,
        Action::Place,
        Action::Inventory,
        Action::Drop,
        Action::Hotbar1,
        Action::Hotbar2,
        Action::Hotbar3,
        Action::Hotbar4,
        Action::Hotbar5,
        Action::Hotbar6,
        Action::Hotbar7,
        Action::Hotbar8,
        Action::Hotbar9,
        Action::EmptyHand,
    ];
    const COUNT: usize = Self::ALL.len();

    /// For hotbar actions, the slot to hold (`None` for an empty hand).
    pub fn hotbar_slot(self) -> Option<Option<u8>> {
        let i = self as usize;
        if (Action::Hotbar1 as usize..=Action::Hotbar9 as usize).contains(&i) {
            Some(Some((i - Action::Hotbar1 as usize) as u8))
        } else {
            (self == Action::EmptyHand).then_some(None)
        }
    }
}

/// A key or a mouse button.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Key(KeyCode),
    Mouse(MouseButton),
}

/// Many-to-one mapping from physical inputs to actions (e.g. left and right Shift both map to
/// [`Action::Down`]).
const BINDINGS: &[(Input, Action)] = &[
    (Input::Key(KeyCode::KeyW), Action::Forward),
    (Input::Key(KeyCode::KeyS), Action::Back),
    (Input::Key(KeyCode::KeyA), Action::Left),
    (Input::Key(KeyCode::KeyD), Action::Right),
    (Input::Key(KeyCode::Space), Action::Up),
    (Input::Key(KeyCode::ShiftLeft), Action::Down),
    (Input::Key(KeyCode::ShiftRight), Action::Down),
    (Input::Key(KeyCode::ControlLeft), Action::Fast),
    (Input::Key(KeyCode::ControlRight), Action::Fast),
    (Input::Key(KeyCode::KeyF), Action::ToggleFlight),
    (Input::Key(KeyCode::Escape), Action::ReleaseMouse),
    (Input::Mouse(MouseButton::Left), Action::Break),
    (Input::Mouse(MouseButton::Right), Action::Place),
    (Input::Key(KeyCode::KeyE), Action::Inventory),
    (Input::Key(KeyCode::KeyQ), Action::Drop),
    (Input::Key(KeyCode::Digit1), Action::Hotbar1),
    (Input::Key(KeyCode::Digit2), Action::Hotbar2),
    (Input::Key(KeyCode::Digit3), Action::Hotbar3),
    (Input::Key(KeyCode::Digit4), Action::Hotbar4),
    (Input::Key(KeyCode::Digit5), Action::Hotbar5),
    (Input::Key(KeyCode::Digit6), Action::Hotbar6),
    (Input::Key(KeyCode::Digit7), Action::Hotbar7),
    (Input::Key(KeyCode::Digit8), Action::Hotbar8),
    (Input::Key(KeyCode::Digit9), Action::Hotbar9),
    (Input::Key(KeyCode::Digit0), Action::EmptyHand),
];

const _: () = assert!(BINDINGS.len() <= u32::BITS as usize);

/// The held actions, with the order they were pressed in.
#[derive(Default)]
pub struct Controls {
    /// Bitset of currently held indices into [`BINDINGS`].
    held_bindings: u32,
    /// For each held action, when it was pressed (a count of presses so far).
    pressed_at: [Option<u64>; Action::COUNT],
    presses: u64,
}

impl Controls {
    /// Records a key or button going down. Returns its action if it wasn't already held (so key
    /// repeats don't count, and don't change the press order).
    pub fn press(&mut self, input: Input) -> Option<Action> {
        let (idx, action) = binding_for(input)?;
        let bit = 1u32 << idx;
        if self.held_bindings & bit != 0 {
            return None;
        }
        self.held_bindings |= bit;
        let slot = &mut self.pressed_at[action as usize];
        if slot.is_some() {
            return None;
        }
        self.presses += 1;
        *slot = Some(self.presses);
        Some(action)
    }

    pub fn release(&mut self, input: Input) {
        let Some((idx, action)) = binding_for(input) else { return };
        self.held_bindings &= !(1u32 << idx);
        // Keep the action held if another input bound to the same action is still down.
        let still_held =
            BINDINGS.iter().enumerate().any(|(i, &(_, a))| a == action && (self.held_bindings & (1u32 << i)) != 0);
        if !still_held {
            self.pressed_at[action as usize] = None;
        }
    }

    /// Releases everything (when the window loses focus, its key-up events go elsewhere).
    pub fn release_all(&mut self) {
        self.held_bindings = 0;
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

fn binding_for(input: Input) -> Option<(usize, Action)> {
    BINDINGS.iter().enumerate().find(|&(_, &(i, _))| i == input).map(|(idx, &(_, action))| (idx, action))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_is_bound_at_least_once() {
        for (i, &action) in Action::ALL.iter().enumerate() {
            assert_eq!(action as usize, i, "{action:?} index mismatch");
            assert!(BINDINGS.iter().any(|&(_, a)| a == action), "{action:?} has no binding");
        }
    }

    #[test]
    fn many_to_one_bindings_keep_action_held_until_all_released() {
        let mut controls = Controls::default();
        assert_eq!(controls.press(Input::Key(KeyCode::ShiftLeft)), Some(Action::Down));
        assert_eq!(controls.press(Input::Key(KeyCode::ShiftRight)), None);
        controls.release(Input::Key(KeyCode::ShiftLeft));
        assert!(controls.held(Action::Down));
        controls.release(Input::Key(KeyCode::ShiftRight));
        assert!(!controls.held(Action::Down));
    }

    #[test]
    fn hotbar_actions() {
        assert_eq!(Action::Hotbar1.hotbar_slot(), Some(Some(0)));
        assert_eq!(Action::Hotbar9.hotbar_slot(), Some(Some(8)));
        assert_eq!(Action::EmptyHand.hotbar_slot(), Some(None));
        assert_eq!(Action::Drop.hotbar_slot(), None);
    }

    #[test]
    fn the_last_pressed_of_opposing_actions_wins() {
        let mut controls = Controls::default();
        let sideways = |c: &Controls| c.axis(Action::Right, Action::Left);
        controls.press(Input::Key(KeyCode::KeyW));
        controls.press(Input::Key(KeyCode::KeyA));
        assert_eq!(sideways(&controls), -1.0);
        controls.press(Input::Key(KeyCode::KeyD));
        assert_eq!(sideways(&controls), 1.0, "D pressed after A");
        // A repeat of A doesn't count as a new press.
        assert_eq!(controls.press(Input::Key(KeyCode::KeyA)), None);
        assert_eq!(sideways(&controls), 1.0);
        controls.release(Input::Key(KeyCode::KeyD));
        assert_eq!(sideways(&controls), -1.0, "back to A");
        controls.release(Input::Key(KeyCode::KeyA));
        assert_eq!(sideways(&controls), 0.0);
        assert_eq!(controls.axis(Action::Forward, Action::Back), 1.0);
    }

    #[test]
    fn up_down_keeps_both_and_the_order() {
        let mut controls = Controls::default();
        controls.press(Input::Key(KeyCode::ShiftLeft));
        controls.press(Input::Key(KeyCode::Space));
        assert_eq!(controls.up_down(), UpDown { up: true, down: true, up_last: true });
        controls.release(Input::Key(KeyCode::ShiftLeft));
        controls.press(Input::Key(KeyCode::ShiftLeft));
        assert_eq!(controls.up_down(), UpDown { up: true, down: true, up_last: false });
        controls.release_all();
        assert_eq!(controls.up_down(), UpDown::NEITHER);
    }
}
