//! Players: where they are and look, their inventory, and what they do each tick.
//!
//! A player is controlled by [`PlayerInput`] (the state of their controls), which the engine
//! turns into movement and [`Action`]s. Actions are checked before they take effect (see
//! [`crate::action`]).
//!
//! - `movement`: walking with physics, or flying.
//! - `hands`: aiming, breaking and placing.
//! - `record`: saving and restoring players.

mod hands;
mod movement;
mod record;

pub use hands::{Breaking, HandInput};
pub use movement::{MoveInput, MoveMode};

use crate::action::{self, Action, Refusal, Sim};
use crate::inventory::{Inventory, InventoryAction};
use crate::items::LooseItems;
use crate::physics::{Body, BodyState};
use crate::raycast::RayHit;
use crate::world::World;
use glam::DVec3;
use hands::{Hands, HeldBlock};
use lambda_world::time::TICK_DURATION;
use lambda_world::{Content, ItemId, ItemRegistry, ItemStack};
use movement::Movement;

/// Identifies a player in the game, for as long as they are in it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PlayerId(pub(crate) u32);

/// Who moves a player and uses their hands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// This engine, from the player's controls ([`PlayerInput`]).
    Local,
    /// Another engine (a client's), which sends the player's poses and actions.
    Remote,
}

/// The state of a player's controls, as of a tick.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct PlayerInput {
    pub movement: MoveInput,
    pub hands: HandInput,
    /// Radians counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon.
    pub pitch: f32,
}

/// Where a player is, where they look and what their hands are doing: everything their engine
/// decides about them (a client's, for its own player), as of a tick.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pose {
    /// Centre of the bottom of the body's box.
    pub feet: DVec3,
    /// Sets the box's size.
    pub body: BodyState,
    /// Where the player sees from, which can lag the body's eye height while it glides to a
    /// new one.
    pub eye: DVec3,
    /// Radians counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon.
    pub pitch: f32,
    /// The block being broken.
    pub breaking: Option<Breaking>,
    /// How far through a swing the arm is (0–1), if swinging.
    pub swing: Option<f32>,
}

/// What others see of a player.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Appearance {
    pub pose: Pose,
    /// The item in their hand.
    pub held: Option<ItemId>,
}

impl Pose {
    /// Unit vector in the direction the player looks.
    pub fn look(&self) -> DVec3 {
        let (sy, cy) = libm::sincos(self.yaw as f64);
        let (sp, cp) = libm::sincos(self.pitch as f64);
        DVec3::new(cp * cy, cp * sy, sp)
    }
}

pub struct Player {
    id: PlayerId,
    name: String,
    control: Control,
    movement: Movement,
    hands: Hands,
    input: PlayerInput,
    pub(crate) inventory: Inventory,
}

impl Player {
    /// With feet at `feet`, looking towards `yaw` and `pitch`.
    pub(crate) fn new(id: PlayerId, name: String, control: Control, (feet, yaw, pitch): (DVec3, f32, f32)) -> Self {
        Self {
            id,
            name,
            control,
            movement: Movement::new(feet),
            hands: Hands::default(),
            input: PlayerInput { yaw, pitch, ..PlayerInput::default() },
            inventory: Inventory::default(),
        }
    }

    pub fn id(&self) -> PlayerId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn body(&self) -> &Body {
        &self.movement.body
    }

    /// Where the player sees from.
    pub fn eye(&self) -> DVec3 {
        self.movement.eye()
    }

    pub fn pose(&self) -> Pose {
        let body = &self.movement.body;
        let (yaw, pitch) = (self.input.yaw, self.input.pitch);
        let (breaking, swing) = (self.hands.breaking(), self.hands.swing());
        Pose { feet: body.pos, body: body.state, eye: self.eye(), yaw, pitch, breaking, swing }
    }

    /// What others see of the player.
    pub fn appearance(&self) -> Appearance {
        Appearance { pose: self.pose(), held: self.inventory.held().map(|stack| stack.item) }
    }

    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    pub fn mode(&self) -> MoveMode {
        self.movement.mode
    }

    /// Switches between walking and flying (a debug mode).
    pub fn set_mode(&mut self, mode: MoveMode) {
        self.movement.set_mode(mode);
    }

    /// Moves the player so their eyes are at `eye`.
    pub fn place_eye(&mut self, eye: DVec3) {
        self.movement.place_eye(eye);
    }

    /// The block aimed at, as of the last tick.
    pub fn target(&self) -> Option<RayHit> {
        self.hands.target()
    }

    /// The block being broken.
    pub fn breaking(&self) -> Option<Breaking> {
        self.hands.breaking()
    }

    /// How far through a swing the arm is (0–1), if swinging.
    pub fn swing(&self) -> Option<f32> {
        self.hands.swing()
    }

    pub(crate) fn set_input(&mut self, input: PlayerInput) {
        self.input = input;
    }

    /// Puts a player controlled elsewhere where their engine says they are.
    pub(crate) fn set_pose(&mut self, pose: Pose) {
        self.movement.set_pose(pose);
        (self.input.yaw, self.input.pitch) = (pose.yaw, pose.pitch);
        self.hands.set(pose.breaking, pose.swing);
    }

    /// Moves, then uses the hands. Returns the actions the hands take, for the engine to apply.
    /// Players controlled elsewhere do nothing.
    pub(crate) fn tick(&mut self, sim: &mut Sim) -> Vec<Action> {
        if self.control == Control::Remote {
            return Vec::new();
        }
        let input = self.input;
        self.movement.tick(TICK_DURATION.as_secs_f64(), input.movement, input.yaw, sim.world);
        let held = self.inventory.held().and_then(|stack| {
            let block = sim.content.items.get(stack.item).block()?;
            Some(HeldBlock { slot: self.inventory.selected()?, block })
        });
        let aim = (self.eye(), self.pose().look());
        self.hands.tick(input.hands, aim, sim.world, &self.movement.body, held)
    }

    /// Checks an action and carries it out.
    pub(crate) fn act(&mut self, action: Action, sim: &mut Sim) -> Result<(), Refusal> {
        let result = action::apply(self, action, sim);
        if let Err(refusal) = result {
            log::debug!("{}: refused {action:?}: {refusal}", self.name);
        }
        result
    }

    /// The action doing `action` to the inventory as it is now.
    pub(crate) fn inventory_action(&self, action: InventoryAction) -> Action {
        Action::Inventory { action, expected: self.inventory.expected(action) }
    }

    /// Puts a stack into the inventory. Returns what doesn't fit.
    pub(crate) fn give(&mut self, stack: ItemStack, items: &ItemRegistry) -> Option<ItemStack> {
        self.inventory.add(stack, items)
    }

    /// Puts a stack into the inventory, dropping what doesn't fit at the player's feet.
    pub(crate) fn give_or_drop(&mut self, stack: ItemStack, world: &World, items: &mut LooseItems, content: &Content) {
        if let Some(rest) = self.give(stack, &content.items) {
            items.drop_at_feet(world, &content.blocks, rest, &self.pose());
        }
    }

    /// Applies an inventory action (already checked), throwing or dropping what comes out.
    pub(crate) fn act_on_inventory(&mut self, action: InventoryAction, sim: &mut Sim) {
        let pose = self.pose();
        match self.inventory.apply(action, &sim.content.items) {
            // Closing the screen puts the carried stack back; what doesn't fit is dropped.
            Some(rest) if action == InventoryAction::Close => {
                sim.items.drop_at_feet(sim.world, &sim.content.blocks, rest, &pose)
            }
            Some(thrown) => sim.items.throw(sim.world.shape(), thrown, &pose),
            None => {}
        }
    }
}
