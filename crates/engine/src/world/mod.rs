//! The loaded part of the world: columns of blocks with their light, block access, and the
//! changes made since they were last collected.
//!
//! Columns are held in `Arc`s so that saving can share a snapshot with the save thread: a write
//! to a column that is currently being saved copies it first ([`Arc::make_mut`]).
//!
//! A column is usable (blocks can be read and written) as soon as it is inserted, but it is
//! *lit* only once its light has been computed, which is time-budgeted
//! ([`World::light_pending`]). Light never spreads into unlit columns; they pull it in from
//! their neighbours when they are lit.

mod light;
#[cfg(test)]
mod light_tests;

pub use light::{Channel, ColumnLight, FULL_SKY, MAX_LIGHT};

use crate::physics::BlockSource;
use lambda_world::coords::MAX_Z;
use lambda_world::{BlockPos, BlockRegistry, BlockState, ChunkColumn, ChunkPos, SectionPos, WorldShape};
use light::Lighter;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Time per tick spent lighting newly loaded columns (lighting a column takes about 3 ms).
pub(crate) const LIGHT_BUDGET: Duration = Duration::from_millis(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlockAccessError {
    #[error("position is outside the world")]
    OutOfWorld,
    #[error("chunk is not loaded")]
    NotLoaded,
}

/// A loaded column.
pub struct Column {
    blocks: Arc<ChunkColumn>,
    /// `None` until the column has been lit.
    light: Option<ColumnLight>,
    /// Changed since it was last handed out for saving.
    dirty: bool,
}

impl Column {
    pub fn blocks(&self) -> &ChunkColumn {
        &self.blocks
    }

    /// The column's light, once it has been lit.
    pub fn light(&self) -> Option<&ColumnLight> {
        self.light.as_ref()
    }
}

/// A block changed from `old` to `new`: enough to undo it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BlockChange {
    /// Canonical.
    pub pos: BlockPos,
    pub old: BlockState,
    pub new: BlockState,
}

/// What changed in the world since the changes were last collected.
#[derive(Default, Debug)]
pub struct Changes {
    /// Block changes, in order.
    pub blocks: Vec<BlockChange>,
    /// Sections whose blocks or light changed, including the neighbouring sections that touch a
    /// changed block on a section boundary. Not counted: the light a newly lit column gives its
    /// neighbours (see `lit`).
    pub sections: FxHashSet<SectionPos>,
    /// Columns lit, in order. Light from a newly lit column only reaches its 8 neighbours.
    pub lit: Vec<ChunkPos>,
    /// Columns unloaded.
    pub removed: Vec<ChunkPos>,
}

impl Changes {
    /// Adds later changes to these.
    pub fn extend(&mut self, later: Changes) {
        self.blocks.extend(later.blocks);
        self.sections.extend(later.sections);
        self.lit.extend(later.lit);
        self.removed.extend(later.removed);
    }
}

pub struct World {
    shape: WorldShape,
    blocks: Arc<BlockRegistry>,
    columns: FxHashMap<ChunkPos, Column>,
    /// Columns waiting to be lit, oldest first.
    unlit: VecDeque<ChunkPos>,
    changes: Changes,
}

impl World {
    pub fn new(shape: WorldShape, blocks: Arc<BlockRegistry>) -> Self {
        Self { shape, blocks, columns: FxHashMap::default(), unlit: VecDeque::new(), changes: Changes::default() }
    }

    pub fn shape(&self) -> WorldShape {
        self.shape
    }

    pub fn blocks(&self) -> &Arc<BlockRegistry> {
        &self.blocks
    }

    // --- blocks -------------------------------------------------------------------------------

    /// The block at `pos` (X need not be canonical).
    pub fn block(&self, pos: BlockPos) -> Result<BlockState, BlockAccessError> {
        let pos = self.check(pos)?;
        let column = self.columns.get(&pos.chunk()).ok_or(BlockAccessError::NotLoaded)?;
        Ok(column.blocks.get(pos.local()))
    }

    /// Sets the block at `pos` (X need not be canonical), marking it as modified and updating
    /// light. Returns the previous state.
    pub fn set_block(&mut self, pos: BlockPos, state: BlockState) -> Result<BlockState, BlockAccessError> {
        let pos = self.check(pos)?;
        let column = self.columns.get_mut(&pos.chunk()).ok_or(BlockAccessError::NotLoaded)?;
        column.dirty = true;
        let old = Arc::make_mut(&mut column.blocks).set(pos.local(), state);
        let lit = column.light.is_some();
        self.changes.blocks.push(BlockChange { pos, old, new: state });
        light::mark_around(self.shape, pos, &mut self.changes.sections);
        if lit {
            self.lighter(true).block_changed(pos);
        }
        Ok(old)
    }

    fn check(&self, pos: BlockPos) -> Result<BlockPos, BlockAccessError> {
        let pos = self.shape.canonical_block(pos);
        if self.shape.contains_block(pos) { Ok(pos) } else { Err(BlockAccessError::OutOfWorld) }
    }

    /// Packed light (sky << 8 | block, in steps; see [`Channel`]) at `pos`. 0 in unloaded and
    /// unlit columns and below the world; full sky light above it.
    pub fn light(&self, pos: BlockPos) -> u16 {
        if pos.z >= MAX_Z {
            return FULL_SKY;
        }
        let pos = self.shape.canonical_block(pos);
        if !pos.z_in_range() {
            return 0;
        }
        self.columns.get(&pos.chunk()).and_then(|c| c.light.as_ref()).map_or(0, |l| l.get(pos.local()))
    }

    // --- columns ------------------------------------------------------------------------------

    /// A loaded column. `pos` must be canonical.
    pub fn column(&self, pos: ChunkPos) -> Option<&Column> {
        self.columns.get(&pos)
    }

    /// A loaded column's blocks. `pos` must be canonical.
    pub fn chunk(&self, pos: ChunkPos) -> Option<&ChunkColumn> {
        self.columns.get(&pos).map(|c| &*c.blocks)
    }

    pub fn is_loaded(&self, pos: ChunkPos) -> bool {
        self.columns.contains_key(&pos)
    }

    /// Whether the column containing horizontal position `(x, y)` is loaded.
    pub fn is_loaded_at(&self, x: f64, y: f64) -> bool {
        let p = self.shape.canonical_block(BlockPos::new(x.floor() as i32, y.floor() as i32, 0));
        self.columns.contains_key(&p.chunk())
    }

    /// Whether a column is loaded and lit. `pos` must be canonical.
    pub fn is_lit(&self, pos: ChunkPos) -> bool {
        self.columns.get(&pos).is_some_and(|c| c.light.is_some())
    }

    pub fn loaded_count(&self) -> usize {
        self.columns.len()
    }

    pub fn unlit_count(&self) -> usize {
        self.unlit.len()
    }

    pub fn dirty_count(&self) -> usize {
        self.columns.values().filter(|c| c.dirty).count()
    }

    pub fn loaded_positions(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.columns.keys().copied()
    }

    /// Adds a column, to be lit later. `dirty` marks it as needing to be saved (e.g. freshly
    /// generated).
    pub(crate) fn insert(&mut self, column: Arc<ChunkColumn>, dirty: bool) {
        let pos = column.pos();
        debug_assert_eq!(pos, self.shape.canonical_chunk(pos));
        self.columns.insert(pos, Column { blocks: column, light: None, dirty });
        self.unlit.push_back(pos);
    }

    /// Removes a column, returning it and whether it has unsaved changes.
    pub(crate) fn remove(&mut self, pos: ChunkPos) -> Option<(Arc<ChunkColumn>, bool)> {
        let column = self.columns.remove(&pos)?;
        if column.light.is_none() {
            self.unlit.retain(|&p| p != pos);
        }
        self.changes.removed.push(pos);
        Some((column.blocks, column.dirty))
    }

    /// Snapshots of all dirty columns, clearing their dirty flags.
    pub(crate) fn take_dirty(&mut self) -> Vec<Arc<ChunkColumn>> {
        self.columns
            .values_mut()
            .filter(|c| c.dirty)
            .map(|c| {
                c.dirty = false;
                Arc::clone(&c.blocks)
            })
            .collect()
    }

    /// Lights waiting columns, oldest first, until `deadline` (at least one, if any wait).
    fn light_pending(&mut self, deadline: Instant) {
        while let Some(pos) = self.unlit.pop_front() {
            self.lighter(false).light_new_column(pos);
            self.changes.lit.push(pos);
            if Instant::now() >= deadline {
                break;
            }
        }
    }

    /// Adds a column and lights it at once, with any others waiting (for tests and tools: the
    /// engine streams columns in itself).
    pub fn insert_lit(&mut self, column: Arc<ChunkColumn>) {
        self.insert(column, false);
        while let Some(pos) = self.unlit.pop_front() {
            self.lighter(false).light_new_column(pos);
            self.changes.lit.push(pos);
        }
    }

    /// How many block changes have been recorded since the changes were last taken.
    pub(crate) fn block_change_count(&self) -> usize {
        self.changes.blocks.len()
    }

    /// The block changes recorded after the first `n`.
    pub(crate) fn block_changes_after(&self, n: usize) -> &[BlockChange] {
        &self.changes.blocks[n..]
    }

    /// Lights waiting columns within this tick's budget.
    pub(crate) fn light_for_a_tick(&mut self) {
        self.light_pending(Instant::now() + LIGHT_BUDGET);
    }

    /// The changes since the last call.
    pub(crate) fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    fn lighter(&mut self, track_changes: bool) -> Lighter<'_> {
        Lighter {
            shape: self.shape,
            blocks: &self.blocks,
            columns: &mut self.columns,
            changed: track_changes.then_some(&mut self.changes.sections),
        }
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
    use lambda_world::Content;

    fn world(content: &Content) -> World {
        let mut w = World::new(WorldShape::new(4, 4).unwrap(), content.blocks.clone());
        w.insert(Arc::new(ChunkColumn::empty(ChunkPos::new(0, 0))), false);
        w
    }

    #[test]
    fn block_access_wraps_checks_bounds_and_records_changes() {
        let content = Content::load_default().unwrap();
        let mut w = world(&content);
        let shape = w.shape();
        let granite = content.blocks.default_state_of("granite");

        let c = shape.circumference_blocks();
        assert_eq!(w.set_block(BlockPos::new(c + 3, 1, 10), granite), Ok(BlockState::AIR));
        assert_eq!(w.block(BlockPos::new(3, 1, 10)), Ok(granite));
        assert_eq!(w.block(BlockPos::new(3, 1, MAX_Z)), Err(BlockAccessError::OutOfWorld));
        assert_eq!(w.block(BlockPos::new(3, shape.max_block_y(), 0)), Err(BlockAccessError::OutOfWorld));
        assert_eq!(w.block(BlockPos::new(40, 1, 0)), Err(BlockAccessError::NotLoaded));
        assert_eq!(w.dirty_count(), 1);

        let changes = w.take_changes();
        let pos = BlockPos::new(3, 1, 10);
        assert_eq!(changes.blocks, vec![BlockChange { pos, old: BlockState::AIR, new: granite }]);
        assert!(
            changes.sections.contains(&SectionPos { chunk: ChunkPos::new(0, 0), index: pos.local().section() as u8 })
        );
        assert!(w.take_changes().blocks.is_empty());
    }

    #[test]
    fn writes_after_snapshot_do_not_affect_it() {
        let content = Content::load_default().unwrap();
        let mut w = world(&content);
        let granite = content.blocks.default_state_of("granite");
        let p = BlockPos::new(1, 1, 1);
        w.set_block(p, granite).unwrap();
        let snapshot = w.take_dirty().pop().unwrap();
        assert_eq!(w.dirty_count(), 0);
        w.set_block(p, BlockState::AIR).unwrap();
        assert_eq!(snapshot.get(p.local()), granite);
        assert_eq!(w.block(p), Ok(BlockState::AIR));
    }

    #[test]
    fn columns_are_lit_later() {
        let content = Content::load_default().unwrap();
        let mut w = world(&content);
        let pos = ChunkPos::new(0, 0);
        assert!(w.is_loaded(pos) && !w.is_lit(pos));
        assert_eq!(w.light(BlockPos::new(1, 1, 1)), 0);
        w.light_for_a_tick();
        assert!(w.is_lit(pos));
        assert_eq!(w.light(BlockPos::new(1, 1, 1)), FULL_SKY);
        assert_eq!(w.take_changes().lit, vec![pos]);
    }
}
