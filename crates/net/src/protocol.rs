//! The messages between a client and the server (design doc §12).
//!
//! A connection starts with [`ClientMessage::Hello`], answered by [`ServerMessage::Welcome`] or
//! [`ServerMessage::Refused`]. After that the client sends its player's controls for every tick
//! it simulates, and its actions, in order ([`InputEvent`]); the server plays them back in that
//! order (`playback`), and sends one [`Update`] per tick. Everything travels reliably and in
//! order.
//!
//! Messages carry runtime block and item ids, so the handshake checks that both sides have the
//! same content ([`lambda_world::Content::fingerprint`]). Columns are sent in the save format,
//! which names its blocks.

use lambda_engine::inventory::Inventory;
use lambda_engine::replica::{EntityChange, Played, PlayerChange};
use lambda_engine::{Action, PlayerId, PlayerInput};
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
pub const PROTOCOL_VERSION: u32 = DEV_PROTOCOL + 5;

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
    /// What the player did since the last message, in order.
    Input(Vec<InputEvent>),
}

/// What a client's player did, in the order it happened. The client's ticks are numbered on
/// its own clock, from the server tick in [`ServerMessage::Welcome`] up.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum InputEvent {
    /// The client simulated its next tick with these controls.
    Tick(PlayerInput),
    /// The client simulated its next tick with the same controls as the one before.
    Same,
    /// The client's clock skipped this many ticks without simulating them (after a stall).
    Skip(u64),
    /// The player took an action (numbered from 1, in order), after the ticks before it.
    Action { seq: u32, action: Action },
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
    /// The server tick it is about. Everything in it happened in that tick (the client's ticks
    /// played back, its actions processed), and states are as of the tick's end.
    pub tick: u64,
    /// Columns entering the view, encoded as in saves (`lambda_save::codec`).
    pub columns: Vec<Vec<u8>>,
    /// Columns leaving the view.
    pub unloaded: Vec<ChunkPos>,
    /// Block changes in the view, in order.
    pub blocks: Vec<(BlockPos, BlockState)>,
    /// The player's inventory, if it changed.
    pub inventory: Option<Inventory>,
    pub entities: Vec<EntityChange>,
    /// Actions refused this tick.
    pub rejected: Vec<u32>,
    /// The client's actions up to this one have been processed.
    pub acknowledged: u32,
    /// How far the client's ticks have been played back, and the player's state there; `None`
    /// if unchanged.
    pub played: Option<Played>,
    /// Other players in view: entering, how they look (when that changed), leaving.
    pub players: Vec<PlayerChange>,
}
