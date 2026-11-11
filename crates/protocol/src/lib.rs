//! Messages exchanged between client and server, and the transports that carry them.
//!
//! Only an in-process transport exists so far (used by single-player). A network transport
//! (milestone 5) will serialise the same messages. Messages carry runtime block ids, so both
//! sides must use identical content; the network handshake will verify this.

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use lambda_core::{BlockPos, BlockState, ChunkColumn, ChunkPos, WorldShape};
use std::sync::Arc;

/// Client → server.
#[derive(Clone, Debug)]
pub enum ClientMessage {
    /// First message on a connection. `load_radius` is how far around the player, in chunks,
    /// the client wants columns sent (the server may clamp it).
    Hello { name: String, load_radius: i32 },
    /// The player's current position.
    Position { x: f64, y: f64, z: f64 },
}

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
