//! Players: where they are and look, their inventory, and what they do each tick.
//!
//! A player is controlled by [`PlayerInput`] (the state of their controls), which the engine
//! turns into movement and [`Action`]s, one tick at a time ([`Player::simulate`]). Actions are
//! checked before they take effect (see [`crate::action`]); breaking and placing are accepted
//! only as the player's hands took them in their last tick.
//!
//! Everything the simulation carries from one tick to the next is the player's
//! [`PlayerState`]. Engines compute it exactly the same way everywhere, so a server simulating a
//! client's player from the same controls gets the same state as the client (design doc §12,
//! Players).
//!
//! - `movement`: walking with physics, or flying.
//! - `hands`: aiming, breaking and placing.
//! - `record`: saving and restoring players.

mod hands;
mod movement;
mod record;

pub(crate) use hands::HeldBlock;
pub use hands::{Breaking, HandInput};
pub use movement::{MoveInput, MoveMode};

use crate::action::{self, Action, Refusal, Sim};
use crate::entities::{Entities, EntityId};
use crate::interaction;
use crate::inventory::{Inventory, InventoryAction};
use crate::physics::{Body, BodyState};
use crate::raycast::RayHit;
use crate::world::World;
use glam::DVec3;
use hands::Hands;
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockRegistry, Content, ItemId, ItemRegistry, ItemStack};
use movement::Movement;
use serde::{Deserialize, Serialize};
use std::f32::consts::FRAC_PI_2;

/// Identifies a player in the game, for as long as they are in it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PlayerId(pub(crate) u32);

/// Who controls a player.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// This engine simulates them every tick, with the controls set by
    /// [`Engine::set_input`](crate::Engine::set_input).
    Local,
    /// Another engine (a client's) sends the controls of each tick it simulated, and the actions
    /// it took; this one plays them back ([`Engine::play`](crate::Engine::play)).
    Remote,
}

/// The state of a player's controls, as of a tick.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerInput {
    pub movement: MoveInput,
    pub hands: HandInput,
    /// Radians counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon.
    pub pitch: f32,
}

/// Where a player is, where they look and what their hands are doing, as of a tick: what others
/// see of them.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Appearance {
    pub pose: Pose,
    /// The item in their hand.
    pub held: Option<ItemId>,
}

impl PlayerInput {
    /// The same controls with anything out of range brought within it (they may come from
    /// another engine): movement axes within −1 to 1, the look finite, and the pitch between
    /// straight down and straight up. Controls in range are unchanged.
    fn sanitized(self) -> Self {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let mut input = self;
        input.movement.forward = finite(input.movement.forward).clamp(-1.0, 1.0);
        input.movement.right = finite(input.movement.right).clamp(-1.0, 1.0);
        input.yaw = finite(input.yaw);
        input.pitch = finite(input.pitch).clamp(-FRAC_PI_2, FRAC_PI_2);
        input
    }
}

impl Pose {
    /// Unit vector in the direction the player looks.
    pub fn look(&self) -> DVec3 {
        let (sy, cy) = libm::sincos(self.yaw as f64);
        let (sp, cp) = libm::sincos(self.pitch as f64);
        DVec3::new(cp * cy, cp * sy, sp)
    }

    /// Whether all floating-point fields and any breaking block state are valid.
    pub fn is_valid(&self, blocks: &BlockRegistry) -> bool {
        self.feet.is_finite()
            && self.eye.is_finite()
            && self.yaw.is_finite()
            && self.pitch.is_finite()
            && self.swing.is_none_or(|s| s.is_finite())
            && self.breaking.is_none_or(|b| blocks.is_valid_state(b.block))
    }
}

impl Appearance {
    /// Whether this appearance contains only finite coordinates and registered block/item ids.
    pub fn is_valid(&self, items: &ItemRegistry, blocks: &BlockRegistry) -> bool {
        self.pose.is_valid(blocks) && self.held.is_none_or(|id| items.is_valid_item(id))
    }
}

/// Everything about a player that their simulation carries from one tick to the next (body,
/// velocity, ground contact, eye lag, movement mode, hands), apart from the controls and the
/// inventory. A server sends it to a client to check its prediction of its own player against.
/// Compared exactly.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    movement: Movement,
    hands: Hands,
}

impl PlayerState {
    /// Centre of the bottom of the body's box.
    pub fn feet(&self) -> DVec3 {
        self.movement.body.pos
    }

    /// Height of the body's box (blocks).
    pub fn height(&self) -> f64 {
        self.movement.body.height()
    }

    /// Whether all floating-point fields are finite (for validating network messages).
    pub fn is_finite(&self) -> bool {
        let b = &self.movement.body;
        b.pos.is_finite()
            && b.vel.is_finite()
            && b.half_width.is_finite()
            && b.wall.is_finite()
            && b.submersion.is_finite()
    }
}

pub struct Player {
    id: PlayerId,
    name: String,
    control: Control,
    movement: Movement,
    hands: Hands,
    input: PlayerInput,
    /// The block aimed at, as of the last tick.
    target: Option<RayHit>,
    /// Breaking and placing the hands did in the last tick that haven't been carried out: the
    /// only ones [`act`](Self::act) accepts.
    hand_actions: Vec<Action>,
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
            target: None,
            hand_actions: Vec::new(),
            inventory: Inventory::default(),
        }
    }

    pub fn id(&self) -> PlayerId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn control(&self) -> Control {
        self.control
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

    /// Moves the player so their eyes are at `eye`. (On a server, the player's client takes this
    /// on when it next hears of the player's state.)
    pub fn place_eye(&mut self, eye: DVec3) {
        self.movement.place_eye(eye);
    }

    /// The block aimed at, as of the last tick.
    pub fn target(&self) -> Option<RayHit> {
        self.target
    }

    /// The block being broken.
    pub fn breaking(&self) -> Option<Breaking> {
        self.hands.breaking()
    }

    /// How far through a swing the arm is (0–1), if swinging.
    pub fn swing(&self) -> Option<f32> {
        self.hands.swing()
    }

    pub(crate) fn input(&self) -> PlayerInput {
        self.input
    }

    pub(crate) fn set_input(&mut self, input: PlayerInput) {
        self.input = input.sanitized();
    }

    pub fn state(&self) -> PlayerState {
        PlayerState { movement: self.movement, hands: self.hands }
    }

    pub(crate) fn set_state(&mut self, state: PlayerState) {
        self.movement = state.movement;
        self.hands = state.hands;
    }

    /// What the player holds that can be placed.
    pub(crate) fn held_block(&self, content: &Content) -> Option<HeldBlock> {
        let stack = self.inventory.held()?;
        let block = content.items.get(stack.item).block()?;
        Some(HeldBlock { slot: self.inventory.selected()?, block })
    }

    /// Simulates one tick with the controls set: moves, then uses the hands, holding `held`.
    /// Returns the breaking and placing the hands did, for the engine to carry out
    /// ([`act`](Self::act)). The result depends only on the player's state, the controls,
    /// `held` and the world.
    pub(crate) fn simulate(&mut self, world: &World, held: Option<HeldBlock>) -> Vec<Action> {
        let input = self.input;
        self.movement.tick(TICK_DURATION.as_secs_f64(), input.movement, input.yaw, world);
        self.target = interaction::target(world, world.blocks(), self.eye(), self.pose().look());
        let actions = self.hands.tick(input.hands, self.target, world, &self.movement.body, held);
        self.hand_actions.clone_from(&actions);
        actions
    }

    /// Runtime snapshot sent in `Welcome` when this player joins a server.
    pub fn welcome(&self) -> crate::sync::WelcomePlayer {
        crate::sync::WelcomePlayer {
            state: self.state(),
            yaw: self.input.yaw,
            pitch: self.input.pitch,
            inventory: self.inventory.clone(),
        }
    }

    /// Restores a runtime snapshot received in multiplayer `Welcome`.
    pub(crate) fn restore_runtime(&mut self, state: PlayerState, yaw: f32, pitch: f32, inventory: Inventory) {
        let fly = state.movement.mode == MoveMode::Fly;
        self.movement = state.movement;
        self.hands = state.hands;
        self.set_input(PlayerInput {
            movement: MoveInput { fly, ..MoveInput::default() },
            yaw,
            pitch,
            ..PlayerInput::default()
        });
        self.inventory = inventory;
    }

    /// Checks an action and carries it out, returning any entities it spawned. Breaking and
    /// placing must be what the hands did in the last tick.
    pub(crate) fn act(&mut self, action: Action, sim: &mut Sim) -> Result<Vec<EntityId>, Refusal> {
        let result = self.take_hand_action(action).and_then(|()| action::apply(self, action, sim));
        if let Err(refusal) = result {
            log::debug!("{}: refused {action:?}: {refusal}", self.name);
        }
        result
    }

    /// Lets [`act`](Self::act) take `action` as if the hands had just done it.
    #[cfg(test)]
    pub(crate) fn as_if_by_hands(&mut self, action: Action) {
        self.hand_actions.push(action);
    }

    /// Fails if `action` is breaking or placing that the hands didn't do in the last tick (or
    /// that was already carried out).
    fn take_hand_action(&mut self, action: Action) -> Result<(), Refusal> {
        if matches!(action, Action::Inventory { .. }) {
            return Ok(());
        }
        let i = self.hand_actions.iter().position(|a| *a == action).ok_or(Refusal::NotByHands)?;
        self.hand_actions.remove(i);
        Ok(())
    }

    /// The action doing `action` to the inventory as it is now.
    pub(crate) fn inventory_action(&self, action: InventoryAction) -> Action {
        Action::Inventory { action, expected: self.inventory.expected(action) }
    }

    /// Puts a stack into the inventory. Returns what doesn't fit.
    pub(crate) fn give(&mut self, stack: ItemStack, items: &ItemRegistry) -> Option<ItemStack> {
        self.inventory.add(stack, items)
    }

    /// Puts a stack into the inventory, dropping what doesn't fit at the player's feet and
    /// returning the spawned item entity id if any.
    pub(crate) fn give_or_drop(
        &mut self,
        stack: ItemStack,
        world: &World,
        entities: &mut Entities,
        content: &Content,
    ) -> Option<EntityId> {
        let rest = self.give(stack, &content.items)?;
        Some(entities.drop_item_at_feet(world, &content.blocks, rest, &self.pose()))
    }

    /// Applies an inventory action (already checked), throwing or dropping what comes out and
    /// returning the spawned entity id if any.
    pub(crate) fn act_on_inventory(&mut self, action: InventoryAction, sim: &mut Sim) -> Option<EntityId> {
        let pose = self.pose();
        match self.inventory.apply(action, &sim.content.items) {
            // Closing the screen puts the carried stack back; what doesn't fit is dropped.
            Some(rest) if action == InventoryAction::Close => {
                Some(sim.entities.drop_item_at_feet(sim.world, &sim.content.blocks, rest, &pose))
            }
            Some(thrown) => Some(sim.entities.throw_item(sim.world.shape(), thrown, &pose)),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_out_of_range_are_brought_within_it() {
        let mut input = PlayerInput { yaw: 1.0, pitch: -0.5, ..PlayerInput::default() };
        input.movement.forward = -1.0;
        assert_eq!(input.sanitized(), input, "in range: unchanged");
        input.movement.forward = f32::NAN;
        input.movement.right = 1e30;
        input.yaw = f32::INFINITY;
        input.pitch = 7.0;
        let sanitized = input.sanitized();
        assert_eq!(
            (sanitized.movement.forward, sanitized.movement.right, sanitized.yaw, sanitized.pitch),
            (0.0, 1.0, 0.0, FRAC_PI_2)
        );
    }
}
