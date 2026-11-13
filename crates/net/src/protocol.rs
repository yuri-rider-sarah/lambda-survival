//! The messages between a client and the server (design doc §12).
//!
//! A connection starts with [`ClientMessage::Hello`], answered by [`ServerMessage::Welcome`] or
//! [`ServerMessage::Refused`]. After that the client sends its pose every tick (unreliably:
//! only the latest matters) and its actions (reliably, in order); the server sends one
//! [`Update`] per tick (reliably, in order).
//!
//! Messages carry runtime block and item ids, so the handshake checks that both sides have the
//! same content ([`lambda_world::Content::fingerprint`]). Columns are sent in the save format,
//! which names its blocks.

use lambda_engine::inventory::Inventory;
use lambda_engine::items::EntityId;
use lambda_engine::physics::ItemBody;
use lambda_engine::player::Pose;
use lambda_engine::{Action, PlayerId};
use lambda_save::PlayerRecord;
use lambda_world::{BlockPos, BlockState, ChunkPos, ItemStack, WorldShape};
use serde::{Deserialize, Serialize};

/// Changes whenever the messages do.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClientMessage {
    /// First message on a connection.
    Hello {
        protocol: u32,
        /// The client's [`lambda_world::Content::fingerprint`].
        content: u64,
        name: String,
        /// How far around the player, in chunks, the client wants the world.
        load_radius: i32,
    },
    /// Where the player is, at client tick `tick`. Sent every tick, unreliably.
    Pose { tick: u64, pose: Pose },
    /// The player took `action` at client tick `tick`. Numbered from 1, in order.
    Action { seq: u32, tick: u64, action: Action },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerMessage {
    /// The player is in the game, as saved (or new), at server tick `tick`.
    Welcome { shape: WorldShape, tick: u64, player: PlayerId, record: PlayerRecord },
    /// The player can't join, and why.
    Refused(String),
    /// What happened in a tick.
    Update(Box<Update>),
}

/// What changed in the client's view during server tick `tick` (states are as of its end).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Update {
    pub tick: u64,
    /// Columns entering the view, encoded as in saves (`lambda_save::codec`).
    pub columns: Vec<Vec<u8>>,
    /// Columns leaving the view.
    pub unloaded: Vec<ChunkPos>,
    /// Block changes in the view, in order.
    pub blocks: Vec<(BlockPos, BlockState)>,
    /// The player's inventory, if it changed.
    pub inventory: Option<Inventory>,
    pub items: Vec<ItemUpdate>,
    /// Actions refused this tick.
    pub rejected: Vec<u32>,
    /// The client's actions up to this one have been processed.
    pub acknowledged: u32,
    /// The latest pose applied: its client tick and the server tick it was applied at.
    pub pose_applied: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ItemUpdate {
    /// An item entered the view (or appeared).
    Added { id: EntityId, stack: ItemStack, body: ItemBody },
    /// An item's motion, sent regularly while it moves.
    Moved { id: EntityId, body: ItemBody },
    /// An item left the view (or was picked up, or despawned).
    Removed(EntityId),
}
