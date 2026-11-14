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
use lambda_engine::player::Pose;
use lambda_engine::replica::{ItemChange, PlayerChange};
use lambda_engine::{Action, PlayerId};
use lambda_save::PlayerRecord;
use lambda_world::{BlockPos, BlockState, ChunkPos, WorldShape};
use serde::{Deserialize, Serialize};

/// Development protocol versions are this and up; released ones are below.
const DEV_PROTOCOL: u32 = 1 << 31;
/// Changes with the messages, so that a client and server that don't speak the same protocol
/// refuse each other instead of misreading messages. A released game version gets the next
/// number below [`DEV_PROTOCOL`]. Between releases, every commit that changes the messages
/// sets it to a new value in the development range (any value not used lately; they needn't be
/// unique, as no release uses them), and the release sets it to the next released number.
pub const PROTOCOL_VERSION: u32 = DEV_PROTOCOL + 1;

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
    pub items: Vec<ItemChange>,
    /// Actions refused this tick.
    pub rejected: Vec<u32>,
    /// The client's actions up to this one have been processed.
    pub acknowledged: u32,
    /// The latest pose applied: its client tick and the server tick it was applied at.
    pub pose_applied: Option<(u64, u64)>,
    /// Other players in view: entering, how they look (when that changed), leaving.
    pub players: Vec<PlayerChange>,
}
