//! Snapshots of a section plus a one-block border, for meshing off the main thread.

use super::{ClientWorld, SectionPos};
use lambda_core::coords::{CHUNK_MASK, CHUNK_SHIFT, CHUNK_SIZE, MIN_Z};
use lambda_core::{BlockState, ChunkPos, LocalPos};

/// Edge length of a padded section.
pub const PAD: usize = CHUNK_SIZE as usize + 2;

/// Blocks and light of a section and its 1-block border. Coordinates run from −1 to
/// `CHUNK_SIZE` on each axis.
pub struct PaddedSection {
    pub pos: SectionPos,
    blocks: Vec<BlockState>,
    light: Vec<u8>,
}

impl PaddedSection {
    #[inline]
    pub fn index(x: i32, y: i32, z: i32) -> usize {
        ((z + 1) as usize * PAD + (y + 1) as usize) * PAD + (x + 1) as usize
    }

    #[inline]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockState {
        self.blocks[Self::index(x, y, z)]
    }

    /// Packed light (sky << 4 | block).
    #[inline]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u8 {
        self.light[Self::index(x, y, z)]
    }

    /// Whether every block of the section proper (not the border) is air.
    pub fn is_empty(&self) -> bool {
        (0..CHUNK_SIZE)
            .all(|z| (0..CHUNK_SIZE).all(|y| (0..CHUNK_SIZE).all(|x| self.block(x, y, z) == BlockState::AIR)))
    }

    /// Builds a padded section from explicit data (tests).
    #[cfg(test)]
    pub fn from_fn(pos: SectionPos, f: impl Fn(i32, i32, i32) -> (BlockState, u8)) -> Self {
        let mut blocks = vec![BlockState::AIR; PAD * PAD * PAD];
        let mut light = vec![0; PAD * PAD * PAD];
        for z in -1..=CHUNK_SIZE {
            for y in -1..=CHUNK_SIZE {
                for x in -1..=CHUNK_SIZE {
                    let (b, l) = f(x, y, z);
                    blocks[Self::index(x, y, z)] = b;
                    light[Self::index(x, y, z)] = l;
                }
            }
        }
        Self { pos, blocks, light }
    }
}

/// Sky light outside the world's height range: full above, none below.
const ABOVE_WORLD_LIGHT: u8 = 0xF0;

impl ClientWorld {
    /// Copies a section and its border. Unloaded neighbours read as air with full sky light;
    /// callers should only mesh [meshable](ClientWorld::is_meshable) columns.
    pub fn padded_section(&self, pos: SectionPos) -> PaddedSection {
        let mut blocks = vec![BlockState::AIR; PAD * PAD * PAD];
        let mut light = vec![0u8; PAD * PAD * PAD];
        let columns: [[Option<&super::ClientColumn>; 3]; 3] = std::array::from_fn(|dy| {
            std::array::from_fn(|dx| {
                let p = ChunkPos::new(pos.chunk.x + dx as i32 - 1, pos.chunk.y + dy as i32 - 1);
                self.columns.get(&self.shape.canonical_chunk(p))
            })
        });
        let base_z = MIN_Z + pos.index as i32 * CHUNK_SIZE;
        for z in -1..=CHUNK_SIZE {
            let wz = base_z + z;
            let out_of_range = !(MIN_Z..lambda_core::coords::MAX_Z).contains(&wz);
            for y in -1..=CHUNK_SIZE {
                let row = &columns[((y + CHUNK_SIZE) >> CHUNK_SHIFT) as usize];
                for x in -1..=CHUNK_SIZE {
                    let i = PaddedSection::index(x, y, z);
                    if out_of_range {
                        light[i] = if wz >= MIN_Z { ABOVE_WORLD_LIGHT } else { 0 };
                        continue;
                    }
                    match row[((x + CHUNK_SIZE) >> CHUNK_SHIFT) as usize] {
                        Some(c) => {
                            let local = LocalPos::new((x & CHUNK_MASK) as u8, (y & CHUNK_MASK) as u8, wz);
                            blocks[i] = c.blocks.get(local);
                            light[i] = c.light.get(local);
                        }
                        None => light[i] = ABOVE_WORLD_LIGHT,
                    }
                }
            }
        }
        PaddedSection { pos, blocks, light }
    }
}
