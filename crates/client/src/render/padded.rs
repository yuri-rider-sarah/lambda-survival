//! Snapshots of a section plus a one-block border, for meshing off the main thread.

use lambda_engine::world::{Column, ColumnLight, FULL_SKY, World};
use lambda_world::coords::{CHUNK_MASK, CHUNK_SHIFT, CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockRegistry, BlockState, ChunkColumn, ChunkPos, LocalPos, SectionPos};

/// Edge length of a padded section.
pub const PAD: usize = CHUNK_SIZE as usize + 2;
/// Deepest open-surface water depth tracked (blocks): depths `0..=MAX_WATER_DEPTH` fit in the
/// 6-bit vertex field (`1..=62`), leaving `63` for [`ROOFED_WATER`].
pub const MAX_WATER_DEPTH: u8 = 61;
/// Sentinel value in `liquid_above` and the 6-bit vertex `water` field indicating that the
/// liquid column is roofed over by an opaque block (or deeper than [`MAX_WATER_DEPTH`]).
pub const ROOFED_WATER: u8 = 63;

/// Blocks and light of a section and its 1-block border. Coordinates run from −1 to
/// `CHUNK_SIZE` on each axis.
pub struct PaddedSection {
    pub pos: SectionPos,
    blocks: Vec<BlockState>,
    light: Vec<u16>,
    /// Per (x, y) of the padded area: liquid blocks stacked directly above the top border
    /// (`0..=MAX_WATER_DEPTH`), or [`ROOFED_WATER`] if capped by an opaque block or deeper.
    liquid_above: Vec<u8>,
    /// Whether any block in the padded volume is a liquid (lets the mesher skip depth scans).
    has_liquid: bool,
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

    /// Packed light (sky << 8 | block, see `lambda_engine::world::Channel`).
    #[inline]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u16 {
        self.light[Self::index(x, y, z)]
    }

    /// Number of liquid blocks stacked directly above the padded area at `(x, y)` (or
    /// [`ROOFED_WATER`] if roofed over / deeper than [`MAX_WATER_DEPTH`]).
    #[inline]
    pub fn liquid_above(&self, x: i32, y: i32) -> u8 {
        self.liquid_above[(y + 1) as usize * PAD + (x + 1) as usize]
    }

    /// Whether the padded snapshot contains any liquid blocks at all.
    #[inline]
    pub fn has_liquid(&self) -> bool {
        self.has_liquid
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
        Self { pos, blocks, light, liquid_above: vec![0; PAD * PAD], has_liquid: true }
    }
}

/// Liquid blocks stacked upwards from `z` at `(x, y)` in `column`, up to [`MAX_WATER_DEPTH`].
/// Returns [`ROOFED_WATER`] if the column hits an opaque ceiling or exceeds [`MAX_WATER_DEPTH`].
/// Skips whole uniform liquid sections at once.
fn liquid_stack(blocks: &BlockRegistry, column: &ChunkColumn, x: u8, y: u8, mut z: i32) -> u8 {
    let mut count = 0;
    let sections = column.sections();
    while count <= MAX_WATER_DEPTH as i32 && z < MAX_Z {
        let in_section = (z - MIN_Z) & CHUNK_MASK;
        let section = &sections[((z - MIN_Z) >> CHUNK_SHIFT) as usize];
        if in_section == 0 && section.as_uniform().is_some_and(|s| blocks.is_liquid(s)) {
            count += CHUNK_SIZE;
            z += CHUNK_SIZE;
            continue;
        }
        let state = column.get(LocalPos::new(x, y, z));
        if blocks.is_liquid(state) {
            count += 1;
            z += 1;
        } else {
            return if blocks.is_opaque(state) { ROOFED_WATER } else { count as u8 };
        }
    }
    if count > MAX_WATER_DEPTH as i32 { ROOFED_WATER } else { count as u8 }
}

/// Light above the world's height range (below it, there is none).
const ABOVE_WORLD_LIGHT: u16 = FULL_SKY;

/// Copies a section and its border. Unloaded and unlit neighbours read as air with full sky
/// light; only sections of meshable columns should be copied (see `terrain`).
pub fn padded_section(world: &World, pos: SectionPos) -> PaddedSection {
    let mut blocks = vec![BlockState::AIR; PAD * PAD * PAD];
    let mut light = vec![0u16; PAD * PAD * PAD];
    let block_reg = world.blocks();
    let shape = world.shape();
    let columns: [[Option<(&ChunkColumn, &ColumnLight)>; 3]; 3] = std::array::from_fn(|dy| {
        std::array::from_fn(|dx| {
            let p = ChunkPos::new(pos.chunk.x + dx as i32 - 1, pos.chunk.y + dy as i32 - 1);
            let column: &Column = world.column(shape.canonical_chunk(p))?;
            Some((column.blocks(), column.light()?))
        })
    });
    let base_z = MIN_Z + pos.index as i32 * CHUNK_SIZE;
    let mut has_liquid = false;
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
                    Some((b, l)) => {
                        let local = LocalPos::new((x & CHUNK_MASK) as u8, (y & CHUNK_MASK) as u8, wz);
                        let state = b.get(local);
                        blocks[i] = state;
                        light[i] = l.get(local);
                        if !has_liquid && block_reg.is_liquid(state) {
                            has_liquid = true;
                        }
                    }
                    None => light[i] = ABOVE_WORLD_LIGHT,
                }
            }
        }
    }
    let top = base_z + CHUNK_SIZE + 1;
    let mut liquid_above = vec![0u8; PAD * PAD];
    if has_liquid {
        for y in -1..=CHUNK_SIZE {
            let row = &columns[((y + CHUNK_SIZE) >> CHUNK_SHIFT) as usize];
            for x in -1..=CHUNK_SIZE {
                // Only scan columns that actually have liquid at the top border.
                if !block_reg.is_liquid(blocks[PaddedSection::index(x, y, CHUNK_SIZE)]) {
                    continue;
                }
                if let Some((b, _)) = row[((x + CHUNK_SIZE) >> CHUNK_SHIFT) as usize] {
                    let (lx, ly) = ((x & CHUNK_MASK) as u8, (y & CHUNK_MASK) as u8);
                    liquid_above[(y + 1) as usize * PAD + (x + 1) as usize] = liquid_stack(block_reg, b, lx, ly, top);
                }
            }
        }
    }
    PaddedSection { pos, blocks, light, liquid_above, has_liquid }
}
