//! Snapshots of a section plus a one-block border, for meshing off the main thread.

use super::{ClientWorld, SectionPos};
use lambda_core::coords::{CHUNK_MASK, CHUNK_SHIFT, CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_core::{BlockState, ChunkPos, LocalPos};

/// Edge length of a padded section.
pub const PAD: usize = CHUNK_SIZE as usize + 2;
/// Deepest water depth tracked (blocks): water deeper than this counts as this deep.
pub const MAX_WATER_DEPTH: u8 = 62;

/// Blocks and light of a section and its 1-block border. Coordinates run from −1 to
/// `CHUNK_SIZE` on each axis.
pub struct PaddedSection {
    pub pos: SectionPos,
    blocks: Vec<BlockState>,
    light: Vec<u16>,
    /// Per (x, y) of the padded area: liquid blocks stacked directly above it, up to
    /// [`MAX_WATER_DEPTH`].
    liquid_above: Vec<u8>,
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

    /// Packed light (sky << 8 | block, see `world::light`).
    #[inline]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u16 {
        self.light[Self::index(x, y, z)]
    }

    /// Number of liquid blocks stacked directly above the padded area at `(x, y)` (capped at
    /// [`MAX_WATER_DEPTH`]).
    #[inline]
    pub fn liquid_above(&self, x: i32, y: i32) -> u8 {
        self.liquid_above[(y + 1) as usize * PAD + (x + 1) as usize]
    }

    /// Whether every block of the section proper (not the border) is air.
    pub fn is_empty(&self) -> bool {
        (0..CHUNK_SIZE)
            .all(|z| (0..CHUNK_SIZE).all(|y| (0..CHUNK_SIZE).all(|x| self.block(x, y, z) == BlockState::AIR)))
    }

    /// Builds a padded section from explicit data (tests).
    #[cfg(test)]
    pub fn from_fn(pos: SectionPos, f: impl Fn(i32, i32, i32) -> (BlockState, u16)) -> Self {
        let mut blocks = vec![BlockState::AIR; PAD * PAD * PAD];
        let mut light = vec![0u16; PAD * PAD * PAD];
        for z in -1..=CHUNK_SIZE {
            for y in -1..=CHUNK_SIZE {
                for x in -1..=CHUNK_SIZE {
                    let (b, l) = f(x, y, z);
                    blocks[Self::index(x, y, z)] = b;
                    light[Self::index(x, y, z)] = l;
                }
            }
        }
        Self { pos, blocks, light, liquid_above: vec![0; PAD * PAD] }
    }
}

impl ClientWorld {
    /// Liquid blocks stacked upwards from `z` at `(x, y)` in `column`, up to
    /// [`MAX_WATER_DEPTH`]. Skips whole sections of liquid at once.
    fn liquid_stack(&self, column: &super::ClientColumn, x: u8, y: u8, mut z: i32) -> u8 {
        let mut count = 0;
        let sections = column.blocks.sections();
        while count < MAX_WATER_DEPTH as i32 && z < MAX_Z {
            let in_section = (z - MIN_Z) & CHUNK_MASK;
            let section = &sections[((z - MIN_Z) >> CHUNK_SHIFT) as usize];
            if in_section == 0 && section.as_uniform().is_some_and(|s| self.blocks.is_liquid(s)) {
                count += CHUNK_SIZE;
                z += CHUNK_SIZE;
            } else if self.blocks.is_liquid(column.blocks.get(LocalPos::new(x, y, z))) {
                count += 1;
                z += 1;
            } else {
                break;
            }
        }
        count.min(MAX_WATER_DEPTH as i32) as u8
    }
}

/// Light above the world's height range (below it, there is none).
const ABOVE_WORLD_LIGHT: u16 = super::light::FULL_SKY;

impl ClientWorld {
    /// Copies a section and its border. Unloaded neighbours read as air with full sky light;
    /// callers should only mesh [meshable](ClientWorld::is_meshable) columns.
    pub fn padded_section(&self, pos: SectionPos) -> PaddedSection {
        let mut blocks = vec![BlockState::AIR; PAD * PAD * PAD];
        let mut light = vec![0u16; PAD * PAD * PAD];
        let columns: [[Option<&super::ClientColumn>; 3]; 3] = std::array::from_fn(|dy| {
            std::array::from_fn(|dx| {
                let p = ChunkPos::new(pos.chunk.x + dx as i32 - 1, pos.chunk.y + dy as i32 - 1);
                self.columns.get(&self.shape.canonical_chunk(p))
            })
        });
        let base_z = MIN_Z + pos.index as i32 * CHUNK_SIZE;
        for z in -1..=CHUNK_SIZE {
            let wz = base_z + z;
            let out_of_range = !(MIN_Z..MAX_Z).contains(&wz);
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
        let top = base_z + CHUNK_SIZE + 1;
        let mut liquid_above = vec![0u8; PAD * PAD];
        for y in -1..=CHUNK_SIZE {
            let row = &columns[((y + CHUNK_SIZE) >> CHUNK_SHIFT) as usize];
            for x in -1..=CHUNK_SIZE {
                if let Some(c) = row[((x + CHUNK_SIZE) >> CHUNK_SHIFT) as usize] {
                    let (lx, ly) = ((x & CHUNK_MASK) as u8, (y & CHUNK_MASK) as u8);
                    liquid_above[(y + 1) as usize * PAD + (x + 1) as usize] = self.liquid_stack(c, lx, ly, top);
                }
            }
        }
        PaddedSection { pos, blocks, light, liquid_above }
    }
}
