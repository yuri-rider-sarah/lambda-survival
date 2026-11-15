//! Saving players between sessions, and restoring them (see `lambda_save::player`).

use super::movement::{MoveInput, MoveMode, Movement};
use super::{Player, PlayerInput};
use crate::inventory::Inventory;
use crate::physics::BodyState;
use glam::DVec3;
use lambda_save::PlayerRecord;
use lambda_world::ItemRegistry;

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

    /// Puts the player back as saved.
    pub(crate) fn restore(&mut self, record: &PlayerRecord, items: &ItemRegistry) {
        let state = BodyState::from_name(&record.body).unwrap_or_else(|| {
            log::warn!("{}: unknown saved body state `{}`; standing", self.name, record.body);
            BodyState::Standing
        });
        let mode = if record.flying { MoveMode::Fly } else { MoveMode::Walk };
        self.movement = Movement::restore(DVec3::from_array(record.feet), state, mode);
        let movement = MoveInput { fly: record.flying, ..MoveInput::default() };
        self.input = PlayerInput { movement, yaw: record.yaw, pitch: record.pitch, ..PlayerInput::default() };
        self.inventory = Inventory::from_record(&record.inventory, items);
    }
}
