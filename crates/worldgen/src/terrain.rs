//! The `terrain` pass: rock, sediment, soil, water and the polar walls, from the model's
//! columns.

use crate::generator::Palette;
use crate::model::{Area, Column, ColumnStrata, Cover, DEEP_CRUST_TOP, Ground, Material, Stone};
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockState, ChunkColumn, LocalPos};

pub(crate) fn generate(col: &mut ChunkColumn, area: &Area<'_>, b: &Palette) {
    let columns = area.chunk_columns(col.pos());
    let origin = col.pos().origin(0);
    let n = CHUNK_SIZE as usize;
    let strata: Vec<ColumnStrata> =
        (0..n * n).map(|k| area.column_strata(origin.x + (k % n) as i32, origin.y + (k / n) as i32)).collect();

    // Whole sections of one rock (or polar ice) from the bottom up, where every column shares it.
    let deep = |k: usize| if columns[k].polar { Some(b.polar_ice) } else { strata[k].deep_crust().map(|s| b.stone(s)) };
    let mut first_z = MIN_Z;
    if let Some(fill) = deep(0).filter(|&fill| (1..n * n).all(|k| deep(k) == Some(fill))) {
        let top_of_fill = columns
            .iter()
            .map(|c| if c.polar { MAX_Z } else { DEEP_CRUST_TOP.min(Profile::new(c, b).sediment_bottom) })
            .min()
            .unwrap_or(MIN_Z);
        for (i, s) in col.sections_mut().iter_mut().enumerate() {
            let top = MIN_Z + (i as i32 + 1) * CHUNK_SIZE;
            if top > top_of_fill {
                break;
            }
            s.fill(fill);
            first_z = top;
        }
    }

    let bottom = first_z.max(MIN_Z + 1);
    let highest = columns.iter().filter(|c| !c.polar).map(|c| c.ground).max().unwrap_or(bottom).max(bottom);
    let rock = area.chunk_strata(col.pos(), bottom, highest);
    let top = columns.iter().map(|c| if c.polar { MAX_Z } else { c.ground.max(c.water) }).max().unwrap_or(bottom);
    // A row of columns at a time, layer upon layer: sections keep their blocks by layer, so
    // writing whole columns into them would miss the cache at nearly every block.
    let mut row = vec![BlockState::AIR; (top.max(bottom) - bottom) as usize * n];
    for y in 0..n {
        row.fill(BlockState::AIR);
        for x in 0..n {
            let (k, c) = (y * n + x, &columns[y * n + x]);
            let mut blocks = row.iter_mut().skip(x).step_by(n).zip(bottom..);
            if c.polar {
                blocks.for_each(|(block, _)| *block = b.polar_ice);
                continue;
            }
            let profile = Profile::new(c, b);
            let upright = rock.upright(x, y);
            let soil_bottom = profile.soil_bottom.max(bottom);
            upright.each(&strata[k], bottom..soil_bottom, profile.sediment_bottom, |ground| {
                if let Some((block, z)) = blocks.next() {
                    *block = profile.ground_block(z, ground, b);
                }
            });
            for (block, z) in blocks.by_ref().take((c.ground - soil_bottom).max(0) as usize) {
                *block = profile.soil_at(z);
            }
            blocks.take_while(|&(_, z)| z < c.water).for_each(|(block, _)| *block = b.water);
        }
        for (layer, z) in row.chunks_exact(n).zip(bottom..) {
            for (x, &state) in layer.iter().enumerate().filter(|(_, s)| **s != BlockState::AIR) {
                col.set_natural(LocalPos::new(x as u8, y as u8, z), state);
            }
        }
        for x in 0..n {
            col.set_natural(LocalPos::new(x as u8, y as u8, MIN_Z), b.bedrock);
        }
    }
}

/// The ground's top block of a column of the world (as [`generate`] makes it).
pub(crate) fn top_block(c: &Column, (x, y): (i32, i32), area: &Area<'_>, b: &Palette) -> BlockState {
    if c.polar {
        return b.polar_ice;
    }
    let z = c.ground - 1;
    let profile = Profile::new(c, b);
    if z >= profile.soil_bottom {
        return profile.soil_at(z);
    }
    let ground = area.ground(&area.column_strata(x, y), (x, y, z), z >= profile.sediment_bottom);
    profile.ground_block(z, ground, b)
}

/// A column's layers, top down: soil (its top block and those under it), loose sediment, and
/// the rock.
struct Profile {
    ground: i32,
    top: BlockState,
    under: BlockState,
    /// The soil's bottom (its lowest block's height).
    soil_bottom: i32,
    sediment_bottom: i32,
    /// Rock from here up is weathered.
    weathered_bottom: i32,
}

impl Profile {
    fn new(c: &Column, b: &Palette) -> Self {
        let (top, under, depth) = surface(c, b);
        let soil_bottom = c.ground - depth;
        Profile {
            ground: c.ground,
            top,
            under,
            soil_bottom,
            sediment_bottom: soil_bottom - c.sediment,
            weathered_bottom: c.ground - c.weathered_depth(),
        }
    }

    /// The soil's block at height `z`.
    fn soil_at(&self, z: i32) -> BlockState {
        if z == self.ground - 1 { self.top } else { self.under }
    }

    /// The block of the ground under the soil at height `z`.
    #[inline]
    fn ground_block(&self, z: i32, ground: Ground, b: &Palette) -> BlockState {
        match ground {
            Ground::Loose(material) => material_blocks(material, b).1,
            Ground::Rock(stone) => b.rock(stone, z >= self.weathered_bottom),
        }
    }
}

/// The column's top block, the blocks under it and their depth.
fn surface(c: &Column, b: &Palette) -> (BlockState, BlockState, i32) {
    let Cover { material, depth } = c.cover();
    let (top, under) = material_blocks(material, b);
    (top, under, depth)
}

/// The blocks of a material: at the ground's top, and under it.
fn material_blocks(material: Material, b: &Palette) -> (BlockState, BlockState) {
    match material {
        Material::Soil => (b.grass, b.dirt),
        Material::Sand => (b.sand, b.sand),
        Material::Gravel => (b.gravel, b.gravel),
        Material::Clay => (b.clay, b.clay),
        // (No depth: the rock below shows.)
        Material::Rock => (b.stone(Stone::Granite), b.stone(Stone::Granite)),
    }
}
