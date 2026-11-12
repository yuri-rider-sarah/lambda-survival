//! The loaded part of the world, and block access.
//!
//! [`World`] is owned by the server's tick thread and accessed without locks. Columns are held
//! in `Arc`s so that saving can share a snapshot with the save thread: a write to a column that
//! is currently being saved copies it first ([`Arc::make_mut`]).

use lambda_core::coords::MAX_Z;
use lambda_core::physics::BlockSource;
use lambda_core::{BlockPos, BlockState, ChunkColumn, ChunkPos, WorldShape};
use rustc_hash::FxHashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlockAccessError {
    #[error("position is outside the world")]
    OutOfWorld,
    #[error("chunk is not loaded")]
    NotLoaded,
}

struct LoadedChunk {
    column: Arc<ChunkColumn>,
    /// Changed since it was last handed out for saving.
    dirty: bool,
}

pub struct World {
    shape: WorldShape,
    chunks: FxHashMap<ChunkPos, LoadedChunk>,
    /// Block changes since the last [`take_changes`](Self::take_changes), in order.
    changes: Vec<(BlockPos, BlockState)>,
}

impl World {
    pub fn new(shape: WorldShape) -> Self {
        Self { shape, chunks: FxHashMap::default(), changes: Vec::new() }
    }

    pub fn shape(&self) -> WorldShape {
        self.shape
    }

    // --- blocks -------------------------------------------------------------------------------

    /// The block at `pos` (X need not be canonical).
    pub fn block(&self, pos: BlockPos) -> Result<BlockState, BlockAccessError> {
        let pos = self.check(pos)?;
        let chunk = self.chunks.get(&pos.chunk()).ok_or(BlockAccessError::NotLoaded)?;
        Ok(chunk.column.get(pos.local()))
    }

    /// Sets the block at `pos` (X need not be canonical), marking it as modified.
    /// Returns the previous state.
    pub fn set_block(&mut self, pos: BlockPos, state: BlockState) -> Result<BlockState, BlockAccessError> {
        let pos = self.check(pos)?;
        let chunk = self.chunks.get_mut(&pos.chunk()).ok_or(BlockAccessError::NotLoaded)?;
        chunk.dirty = true;
        self.changes.push((pos, state));
        Ok(Arc::make_mut(&mut chunk.column).set(pos.local(), state))
    }

    fn check(&self, pos: BlockPos) -> Result<BlockPos, BlockAccessError> {
        let pos = self.shape.canonical_block(pos);
        if self.shape.contains_block(pos) { Ok(pos) } else { Err(BlockAccessError::OutOfWorld) }
    }

    // --- chunks -------------------------------------------------------------------------------

    /// A loaded column. `pos` must be canonical.
    pub fn chunk(&self, pos: ChunkPos) -> Option<&ChunkColumn> {
        self.chunks.get(&pos).map(|c| &*c.column)
    }

    /// A shared snapshot of a loaded column (copy-on-write; cheap).
    pub(crate) fn snapshot(&self, pos: ChunkPos) -> Option<Arc<ChunkColumn>> {
        self.chunks.get(&pos).map(|c| c.column.clone())
    }

    /// Block changes (canonical positions) since the last call, in order.
    pub(crate) fn take_changes(&mut self) -> Vec<(BlockPos, BlockState)> {
        std::mem::take(&mut self.changes)
    }

    pub fn is_loaded(&self, pos: ChunkPos) -> bool {
        self.chunks.contains_key(&pos)
    }

    pub fn loaded_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn dirty_count(&self) -> usize {
        self.chunks.values().filter(|c| c.dirty).count()
    }

    pub fn loaded_positions(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.chunks.keys().copied()
    }

    /// Adds a column. `dirty` marks it as needing to be saved (e.g. freshly generated).
    pub(crate) fn insert(&mut self, column: Arc<ChunkColumn>, dirty: bool) {
        let pos = column.pos();
        debug_assert_eq!(pos, self.shape.canonical_chunk(pos));
        self.chunks.insert(pos, LoadedChunk { column, dirty });
    }

    /// Removes a column, returning it and whether it has unsaved changes.
    pub(crate) fn remove(&mut self, pos: ChunkPos) -> Option<(Arc<ChunkColumn>, bool)> {
        self.chunks.remove(&pos).map(|c| (c.column, c.dirty))
    }

    /// Snapshots of all dirty columns, clearing their dirty flags.
    pub(crate) fn take_dirty(&mut self) -> Vec<Arc<ChunkColumn>> {
        self.chunks
            .values_mut()
            .filter(|c| c.dirty)
            .map(|c| {
                c.dirty = false;
                Arc::clone(&c.column)
            })
            .collect()
    }
}

/// Blocks for physics and placement rules: above the world is open air; below it, beyond the
/// polar walls and in unloaded columns, blocks are unknown.
impl BlockSource for World {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        if pos.z >= MAX_Z {
            return Some(BlockState::AIR);
        }
        self.block(pos).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_core::Content;

    #[test]
    fn block_access_wraps_and_checks_bounds() {
        let content = Content::load_default().unwrap();
        let shape = WorldShape::new(4, 4).unwrap();
        let mut w = World::new(shape);
        w.insert(Arc::new(ChunkColumn::empty(ChunkPos::new(0, 0))), false);
        let granite = content.blocks.default_state_of("granite");

        let c = shape.circumference_blocks();
        assert_eq!(w.set_block(BlockPos::new(c + 3, 1, 10), granite), Ok(BlockState::AIR));
        assert_eq!(w.block(BlockPos::new(3, 1, 10)), Ok(granite));
        assert_eq!(w.block(BlockPos::new(3, 1, 1000)), Err(BlockAccessError::OutOfWorld));
        assert_eq!(w.block(BlockPos::new(3, shape.max_block_y(), 0)), Err(BlockAccessError::OutOfWorld));
        assert_eq!(w.block(BlockPos::new(40, 1, 0)), Err(BlockAccessError::NotLoaded));
        assert_eq!(w.dirty_count(), 1);
    }

    #[test]
    fn writes_after_snapshot_do_not_affect_it() {
        let content = Content::load_default().unwrap();
        let mut w = World::new(WorldShape::new(4, 4).unwrap());
        w.insert(Arc::new(ChunkColumn::empty(ChunkPos::new(0, 0))), false);
        let granite = content.blocks.default_state_of("granite");
        let p = BlockPos::new(1, 1, 1);
        w.set_block(p, granite).unwrap();
        let snapshot = w.take_dirty().pop().unwrap();
        assert_eq!(w.dirty_count(), 0);
        w.set_block(p, BlockState::AIR).unwrap();
        assert_eq!(snapshot.get(p.local()), granite);
        assert_eq!(w.block(p), Ok(BlockState::AIR));
    }
}
