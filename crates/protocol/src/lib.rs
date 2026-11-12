//! Messages exchanged between client and server, and the transports that carry them.
//!
//! Only an in-process transport exists so far (used by single-player). A network transport
//! (milestone 5) will serialise the same messages. Messages carry runtime block and item ids, so
//! both sides must use identical content; the network handshake will verify this.

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use glam::DVec3;
use lambda_core::inventory::{Inventory, InventoryAction, ItemStack};
use lambda_core::physics::BodyState;
use lambda_core::{BlockPos, BlockState, ChunkColumn, ChunkPos, Face, WorldShape};
use std::sync::Arc;

/// Client → server.
#[derive(Clone, Debug)]
pub enum ClientMessage {
    /// First message on a connection. `load_radius` is how far around the player, in chunks,
    /// the client wants columns sent (the server may clamp it).
    Hello { name: String, load_radius: i32 },
    /// Where the player is and looks. Sent periodically, and before every action, so the server
    /// judges actions from where the player was when taking them.
    Pose(Pose),
    /// An inventory action, numbered so the client can tell which of its predictions a
    /// [`ServerMessage::Inventory`] includes.
    Inventory { seq: u32, action: InventoryAction },
    /// The player broke the block (having held the button long enough).
    BreakBlock(BlockPos),
    /// The player placed the held block against a face of the block `target`.
    PlaceBlock { target: BlockPos, face: Face },
}

/// Where a player is and where they look.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Pose {
    /// Centre of the bottom of the body's box. X need not be canonical.
    pub feet: DVec3,
    /// Sets the box's size.
    pub body: BodyState,
    /// Where the player sees from: the camera, which can lag the body's eye height while it
    /// glides to a new one.
    pub eye: DVec3,
    /// Radians counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon.
    pub pitch: f32,
}

impl Pose {
    /// Unit vector in the direction the player looks.
    pub fn look(&self) -> DVec3 {
        let (sy, cy) = (self.yaw as f64).sin_cos();
        let (sp, cp) = (self.pitch as f64).sin_cos();
        DVec3::new(cp * cy, cp * sy, sp)
    }
}

/// Identifies an entity (for now, a loose item) for as long as it exists.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct EntityId(pub u64);

/// Server → client.
#[derive(Clone, Debug)]
pub enum ServerMessage {
    /// Reply to `Hello`.
    Welcome {
        shape: WorldShape,
        game_time: u64,
        spawn: [f64; 3],
    },
    /// A column entering the client's view. Snapshots are shared copy-on-write.
    Chunk(Arc<ChunkColumn>),
    /// A column leaving the client's view.
    UnloadChunk(ChunkPos),
    BlockChanged {
        pos: BlockPos,
        state: BlockState,
    },
    /// Periodic game time synchronisation.
    Time(u64),
    /// The player's inventory, after the client's inventory actions up to `seq` (and anything
    /// else that changed it since).
    Inventory {
        seq: u32,
        inventory: Box<Inventory>,
    },
    /// A loose item came into view (or into existence).
    ItemAdded {
        id: EntityId,
        stack: ItemStack,
        pos: DVec3,
    },
    ItemMoved {
        id: EntityId,
        pos: DVec3,
    },
    /// A loose item left the view, was picked up or despawned.
    ItemRemoved(EntityId),
}

/// Outcome of polling a connection.
pub enum Poll<T> {
    Message(T),
    Empty,
    Disconnected,
}

/// One end of a connection, sending `S` and receiving `R`.
pub struct Endpoint<S, R> {
    tx: Sender<S>,
    rx: Receiver<R>,
}

impl<S, R> Endpoint<S, R> {
    /// Sends a message. Returns `false` if the other end is gone.
    pub fn send(&self, message: S) -> bool {
        self.tx.send(message).is_ok()
    }

    pub fn poll(&self) -> Poll<R> {
        match self.rx.try_recv() {
            Ok(m) => Poll::Message(m),
            Err(TryRecvError::Empty) => Poll::Empty,
            Err(TryRecvError::Disconnected) => Poll::Disconnected,
        }
    }
}

/// The client's end of a connection.
pub type ClientEnd = Endpoint<ClientMessage, ServerMessage>;
/// The server's end of a connection.
pub type ServerEnd = Endpoint<ServerMessage, ClientMessage>;

/// Creates a connected pair for an in-process connection.
pub fn local_pair() -> (ClientEnd, ServerEnd) {
    let (c2s_tx, c2s_rx) = unbounded();
    let (s2c_tx, s2c_rx) = unbounded();
    (Endpoint { tx: c2s_tx, rx: s2c_rx }, Endpoint { tx: s2c_tx, rx: c2s_rx })
}
