//! Saving players between sessions, and restoring them (see `lambda_save::player`).

use super::movement::{MoveInput, MoveMode, Movement};
use super::{Player, PlayerInput};
use crate::inventory::Inventory;
use crate::physics::{BodyState, PLAYER_HALF_WIDTH};
use glam::DVec3;
use lambda_save::PlayerRecord;
use lambda_world::coords::{MAX_Z, MIN_Z};
use lambda_world::{ItemRegistry, ItemStack, WorldShape};

impl Player {
    /// The player as saved.
    pub fn record(&self, items: &ItemRegistry) -> PlayerRecord {
        let pose = self.pose();
        PlayerRecord {
            feet: pose.feet.to_array(),
            yaw: pose.yaw,
            pitch: pose.pitch,
            body: pose.body.name().to_owned(),
            flying: self.mode() == MoveMode::Fly,
            inventory: self.inventory.to_record(items),
        }
    }

    /// Puts the player back as saved, sanitising position and look. Returns any cursor stack
    /// that didn't fit back into the inventory (for the caller to drop at the player's feet).
    pub(crate) fn restore(
        &mut self,
        record: &PlayerRecord,
        shape: WorldShape,
        fallback_feet: DVec3,
        items: &ItemRegistry,
    ) -> Option<ItemStack> {
        let state = BodyState::from_name(&record.body).unwrap_or_else(|| {
            log::warn!("{}: unknown saved body state `{}`; standing", self.name, record.body);
            BodyState::Standing
        });
        let raw_feet = DVec3::from_array(record.feet);
        let feet = if raw_feet.is_finite() {
            DVec3::new(
                shape.wrap_x_f64(raw_feet.x),
                raw_feet.y.clamp(
                    shape.min_block_y() as f64 + PLAYER_HALF_WIDTH,
                    shape.max_block_y() as f64 - PLAYER_HALF_WIDTH,
                ),
                raw_feet.z.clamp(MIN_Z as f64, MAX_Z as f64 + 256.0),
            )
        } else {
            log::warn!("{}: non-finite saved feet {:?}; using fallback", self.name, record.feet);
            fallback_feet
        };
        let mode = if record.flying { MoveMode::Fly } else { MoveMode::Walk };
        self.movement = Movement::restore(feet, state, mode);
        let movement = MoveInput { fly: record.flying, ..MoveInput::default() };
        self.set_input(PlayerInput { movement, yaw: record.yaw, pitch: record.pitch, ..PlayerInput::default() });
        self.inventory = Inventory::from_record(&record.inventory, items);
        self.inventory.take_cursor()
    }
}
