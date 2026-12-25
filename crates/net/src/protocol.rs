//! The messages between a client and the server (design doc §12).
//!
//! Over QUIC, the control stream begins with an unversioned 8-byte header ([`WIRE_MAGIC`] plus
//! [`PROTOCOL_VERSION`]) so version mismatches always produce a clean refusal even if message
//! schemas change. After that, a connection starts with [`ClientMessage::Hello`], answered by
//! [`ServerMessage::Welcome`] or [`ServerMessage::Refused`]. The client sends its player's
//! controls for every tick it simulates, and its actions, in order ([`InputEvent`]); the server
//! plays them back in that order (`playback`), sends one [`Update`] per tick on the control
//! stream, and streams new chunk columns ([`BulkColumn`]) on a separate lower-priority bulk
//! stream so chunk transfers never stall tick updates.
//!
//! Messages and wire columns carry runtime block and item ids, so the handshake checks that
//! both sides have the same content ([`lambda_world::Content::fingerprint`]).

use lambda_engine::sync::{TickUpdate, WelcomePlayer};
use lambda_engine::{Action, PlayerId, PlayerInput};
use lambda_world::{ChunkPos, WorldShape};
use serde::{Deserialize, Serialize};

/// Unversioned 4-byte wire magic prefix written at the start of every QUIC control stream.
pub const WIRE_MAGIC: [u8; 4] = *b"LSUR";

/// Development protocol versions are this and up; released ones are below.
const DEV_PROTOCOL: u32 = 1 << 31;
/// Changes with the messages, so that a client and server that don't speak the same protocol
/// refuse each other instead of misreading messages. A released game version gets the next
/// number below [`DEV_PROTOCOL`]. Between releases, every commit that changes the messages
/// sets it to a new value in the development range (any value not used lately; they needn't be
/// unique, as no release uses them), and the release sets it to the next released number.
pub const PROTOCOL_VERSION: u32 = DEV_PROTOCOL + 8;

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
    /// Acknowledges receipt of chunk columns sent on the bulk stream so the server can flush
    /// any block edits that happened while those columns were in flight and start syncing
    /// entities in them.
    ReceivedColumns(Vec<ChunkPos>),
    /// Graceful disconnect initiated by the client.
    Bye,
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
    /// The player is in the game, as restored (or new), at server tick `tick`.
    Welcome { shape: WorldShape, tick: u64, player: PlayerId, state: Box<WelcomePlayer> },
    /// The player could not join (during handshake), and why.
    Refused(String),
    /// The server disconnected an already-joined player (shutdown, protocol violation, etc.).
    Kicked(String),
    /// What happened in a tick.
    Update(Box<Update>),
}

/// What changed in the client's view during one server tick, as of its end.
pub type Update = TickUpdate<Vec<u8>>;

/// A wire-encoded chunk column sent over the lower-priority bulk stream, tagged with the server
/// tick at which it was snapshotted so the client orders it cleanly with [`Update`]s.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BulkColumn {
    pub tick: u64,
    pub bytes: Vec<u8>,
}
