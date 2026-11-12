//! The client's copy of the world: columns received from the server, with light.
//!
//! Tracks which sections need their meshes rebuilt, for the renderer to pick up.

mod light;
mod padded;

#[cfg(test)]
pub use light::FULL_SKY;
pub use light::{ColumnLight, MAX_LIGHT};
pub use padded::{MAX_WATER_DEPTH, PAD, PaddedSection};

use lambda_core::coords::{CHUNK_SIZE, MIN_Z};
use lambda_core::physics::BlockSource;
use lambda_core::{BlockPos, BlockRegistry, BlockState, ChunkColumn, ChunkPos, WorldShape};
use light::Lighter;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

/// Columns loaded beyond the view radius so that everything within it can be meshed.
///
/// A column is meshed only once its 8 neighbours are loaded (up to √2 chunks further out), and
/// columns are selected by the distance between chunk centres, which can differ from block
/// distances by up to √2/2 chunks at each end. 2 + √2 ≈ 2.83 rounds up to 3.
pub const LOAD_MARGIN: i32 = 3;

/// A vertical section of a column, the unit of meshing.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SectionPos {
    pub chunk: ChunkPos,
    /// `0..SECTION_COUNT`, bottom to top.
    pub index: u8,
}

pub struct ClientColumn {
    pub blocks: Arc<ChunkColumn>,
    pub light: ColumnLight,
}

pub struct ClientWorld {
    shape: WorldShape,
    blocks: Arc<BlockRegistry>,
    columns: FxHashMap<ChunkPos, ClientColumn>,
    /// Sections whose meshes are out of date.
    dirty: FxHashSet<SectionPos>,
}

impl ClientWorld {
    pub fn new(shape: WorldShape, blocks: Arc<BlockRegistry>) -> Self {
        Self { shape, blocks, columns: FxHashMap::default(), dirty: FxHashSet::default() }
    }

    pub fn shape(&self) -> WorldShape {
        self.shape
    }

    pub fn blocks(&self) -> &Arc<BlockRegistry> {
        &self.blocks
    }

    /// Packed light (sky << 8 | block, in steps; see [`light`]) at `pos`; 0 if unloaded.
    pub fn light(&self, pos: BlockPos) -> u16 {
        let pos = self.shape.canonical_block(pos);
        if !pos.z_in_range() {
            return 0;
        }
        self.columns.get(&pos.chunk()).map_or(0, |c| c.light.get(pos.local()))
    }

    pub fn column(&self, pos: ChunkPos) -> Option<&ClientColumn> {
        self.columns.get(&pos)
    }

    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// Whether the column containing horizontal position `(x, y)` is loaded.
    pub fn is_loaded_at(&self, x: f64, y: f64) -> bool {
        let p = self.shape.canonical_block(BlockPos::new(x.floor() as i32, y.floor() as i32, 0));
        self.columns.contains_key(&p.chunk())
    }

    /// Whether a column's mesh can be built: it and its eight neighbours are loaded (positions
    /// beyond the polar walls count as loaded).
    pub fn is_meshable(&self, pos: ChunkPos) -> bool {
        (-1..=1).all(|dy| {
            (-1..=1).all(|dx| {
                let p = self.shape.canonical_chunk(ChunkPos::new(pos.x + dx, pos.y + dy));
                !self.shape.contains_chunk(p) || self.columns.contains_key(&p)
            })
        })
    }

    pub fn insert_column(&mut self, column: Arc<ChunkColumn>) {
        let pos = column.pos();
        self.columns.insert(pos, ClientColumn { blocks: column, light: ColumnLight::default() });
        self.lighter(false).light_new_column(pos);
        // Columns in the 3×3 neighbourhood that are meshable now only just became so (they
        // needed this column), so each column is marked once, after all the light that can
        // reach it from its neighbours has arrived.
        for dy in -1..=1 {
            for dx in -1..=1 {
                let p = self.shape.canonical_chunk(ChunkPos::new(pos.x + dx, pos.y + dy));
                if !self.is_meshable(p) {
                    continue;
                }
                if let Some(c) = self.columns.get(&p) {
                    for (i, s) in c.blocks.sections().iter().enumerate() {
                        if s.as_uniform() != Some(BlockState::AIR) {
                            self.dirty.insert(SectionPos { chunk: p, index: i as u8 });
                        }
                    }
                }
            }
        }
    }

    pub fn remove_column(&mut self, pos: ChunkPos) {
        self.columns.remove(&pos);
    }

    /// Applies a block change from the server.
    pub fn set_block(&mut self, pos: BlockPos, state: BlockState) {
        let pos = self.shape.canonical_block(pos);
        let Some(column) = self.columns.get_mut(&pos.chunk()) else { return };
        Arc::make_mut(&mut column.blocks).set(pos.local(), state);
        light::mark_around(self.shape, pos, &mut self.dirty);
        // Meshes record the depth of water above each face, so water further down may change.
        let below = pos.offset(0, 0, -1);
        if self.block_at(below).is_some_and(|s| self.blocks.is_liquid(s)) {
            let lowest = (below.z - MAX_WATER_DEPTH as i32).max(MIN_Z);
            // One position per section in the range (plus the lowest), each marking its section.
            for z in (lowest..=below.z).rev().step_by(CHUNK_SIZE as usize).chain([lowest]) {
                light::mark_around(self.shape, BlockPos::new(pos.x, pos.y, z), &mut self.dirty);
            }
        }
        self.lighter(true).block_changed(pos);
    }

    /// Sections whose meshes need rebuilding since the last call.
    pub fn take_dirty(&mut self) -> FxHashSet<SectionPos> {
        std::mem::take(&mut self.dirty)
    }

    fn lighter(&mut self, track_dirty: bool) -> Lighter<'_> {
        Lighter {
            shape: self.shape,
            blocks: &self.blocks,
            columns: &mut self.columns,
            dirty: track_dirty.then_some(&mut self.dirty),
        }
    }
}

/// Blocks for physics: above the world is open air; below it, beyond the polar walls and in
/// unloaded columns, blocks are unknown (and so solid).
impl BlockSource for ClientWorld {
    fn block_at(&self, pos: BlockPos) -> Option<BlockState> {
        if pos.z >= lambda_core::coords::MAX_Z {
            return Some(BlockState::AIR);
        }
        let pos = self.shape.canonical_block(pos);
        if !self.shape.contains_block(pos) {
            return None;
        }
        self.columns.get(&pos.chunk()).map(|c| c.blocks.get(pos.local()))
    }
}

#[cfg(test)]
mod tests;
