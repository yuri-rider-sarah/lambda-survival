//! Server messages waiting to be applied.
//!
//! Integrating a column is expensive (lighting), so columns are applied a few per frame, and
//! after joining hundreds of them can be waiting. Only messages about a column need to wait
//! for the ones before them about the same column (a block change can't be applied before its
//! column arrives). Everything else, including block changes in columns already applied, takes
//! effect at once, so breaking a block doesn't wait for the world to finish loading.

use lambda_core::ChunkPos;
use lambda_protocol::ServerMessage;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;

#[derive(Default)]
pub struct Backlog {
    queue: VecDeque<ServerMessage>,
    /// Messages in the queue per column.
    queued: FxHashMap<ChunkPos, u32>,
}

impl Backlog {
    /// Takes a message from the server. Returns it if it can be applied now; otherwise it
    /// waits in the queue.
    pub fn admit(&mut self, message: ServerMessage) -> Option<ServerMessage> {
        let Some(chunk) = column_of(&message) else { return Some(message) };
        let waiting = self.queued.get(&chunk).is_some_and(|&n| n > 0);
        if !waiting && !matches!(message, ServerMessage::Chunk(_)) {
            return Some(message);
        }
        *self.queued.entry(chunk).or_default() += 1;
        self.queue.push_back(message);
        None
    }

    /// The oldest waiting message.
    pub fn pop(&mut self) -> Option<ServerMessage> {
        let message = self.queue.pop_front()?;
        if let Some(chunk) = column_of(&message)
            && let Some(n) = self.queued.get_mut(&chunk)
        {
            *n -= 1;
            if *n == 0 {
                self.queued.remove(&chunk);
            }
        }
        Some(message)
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// The column a message is about, if it is about one. Positions from the server are
/// canonical.
fn column_of(message: &ServerMessage) -> Option<ChunkPos> {
    match message {
        ServerMessage::Chunk(column) => Some(column.pos()),
        ServerMessage::UnloadChunk(pos) => Some(*pos),
        ServerMessage::BlockChanged { pos, .. } => Some(pos.chunk()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_core::{BlockPos, BlockState, ChunkColumn};
    use std::sync::Arc;

    fn chunk(x: i32) -> ServerMessage {
        ServerMessage::Chunk(Arc::new(ChunkColumn::empty(ChunkPos::new(x, 0))))
    }

    fn change(x: i32) -> ServerMessage {
        ServerMessage::BlockChanged { pos: BlockPos::new(x * 32 + 1, 1, 1), state: BlockState::AIR }
    }

    #[test]
    fn only_messages_about_waiting_columns_wait() {
        let mut backlog = Backlog::default();
        assert!(backlog.admit(chunk(0)).is_none(), "columns always wait");
        assert!(backlog.admit(change(0)).is_none(), "its column hasn't been applied yet");
        assert!(backlog.admit(change(5)).is_some(), "a column already applied");
        assert!(backlog.admit(ServerMessage::Time(3)).is_some());
        assert!(matches!(backlog.pop(), Some(ServerMessage::Chunk(_))));
        // The earlier change to column 0 is still waiting, so later ones wait behind it.
        assert!(backlog.admit(change(0)).is_none());
        assert!(matches!(backlog.pop(), Some(ServerMessage::BlockChanged { .. })));
        assert!(matches!(backlog.pop(), Some(ServerMessage::BlockChanged { .. })));
        assert!(backlog.is_empty());
        assert!(backlog.admit(change(0)).is_some(), "nothing waits for column 0 any more");
        assert!(backlog.admit(ServerMessage::UnloadChunk(ChunkPos::new(0, 0))).is_some());
    }
}
