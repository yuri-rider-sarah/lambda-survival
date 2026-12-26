//! The `terrain` pass: rock, sediment, soil, water and the polar walls, from the model's
//! columns; then the `caves` in it, which share what it worked out.
//!
//! `exposed`: the deposits that show on the surface it makes.

mod exposed;

use crate::caves;
use crate::generator::Palette;
use crate::model::{Area, Column, Cover, Deposit, Lens, Material};
use crate::planet::Soil;
use crate::rock::{ColumnStrata, DEEP_CRUST_TOP, Ground, Loose, Stone};
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockState, ChunkColumn, LocalPos};

pub(crate) use exposed::exposed;
pub use exposed::{Exposure, Exposures};

/// `area` must cover the chunk and [`caves::MARGIN`] around it.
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
            let soil_bottom = profile.soil_bottom.max(bottom);
            rock.each((x, y), &strata[k], bottom..soil_bottom, profile.sediment_bottom, |ground| {
                if let Some((block, z)) = blocks.next() {
                    *block = profile.ground_block(z, ground, b);
                }
            });
            for (block, z) in blocks.by_ref().take((c.ground - soil_bottom).max(0) as usize) {
                *block = profile.soil_at(z, b);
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
    caves::carve(col, area, &columns, &strata, &rock, b);
}

/// The ground's top block of a column of the world (as [`generate`] makes it, caves and veins aside).
pub(crate) fn top_block(c: &Column, (x, y): (i32, i32), area: &Area<'_>, b: &Palette) -> BlockState {
    if c.polar {
        return b.polar_ice;
    }
    let z = c.ground - 1;
    let profile = Profile::new(c, b);
    if z >= profile.soil_bottom {
        return profile.soil_at(z, b);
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
    /// Rock salt from here up has dissolved.
    dissolved_bottom: i32,
    lens: Option<Lens>,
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
            dissolved_bottom: c.ground - c.dissolved_depth(),
            lens: c.lens,
        }
    }

    /// The soil's block at height `z`.
    fn soil_at(&self, z: i32, b: &Palette) -> BlockState {
        self.with_deposit(z, if z == self.ground - 1 { self.top } else { self.under }, b)
    }

    /// The block at height `z` of the soil or loose sediment, `usual` where no deposit is.
    #[inline]
    fn with_deposit(&self, z: i32, usual: BlockState, b: &Palette) -> BlockState {
        match self.lens {
            Some(lens) if (lens.bottom..lens.top).contains(&z) => match lens.deposit {
                Deposit::BogIron => b.bog_iron,
                Deposit::Bauxite => b.bauxite,
                Deposit::Gold if usual == b.gravel => b.gold_gravel,
                Deposit::Tin if usual == b.gravel => b.tin_gravel,
                Deposit::Flint if usual == b.gravel => b.flint_gravel,
                Deposit::Gold | Deposit::Tin | Deposit::Flint => usual,
            },
            _ => usual,
        }
    }

    /// The block of the ground under the soil at height `z`.
    #[inline]
    fn ground_block(&self, z: i32, ground: Ground, b: &Palette) -> BlockState {
        match ground {
            Ground::Loose(Loose::Gravel) => self.with_deposit(z, b.gravel, b),
            Ground::Loose(Loose::Sand) => b.sand,
            Ground::Loose(Loose::Mud) => b.clay,
            Ground::Rock(Stone::RockSalt) if z >= self.dissolved_bottom => b.stone(Stone::Shale),
            Ground::Rock(stone) => b.rock(stone, z >= self.weathered_bottom),
        }
    }
}

/// The column's top block, the blocks under it and their depth.
fn surface(c: &Column, b: &Palette) -> (BlockState, BlockState, i32) {
    let Cover { material, depth } = c.cover();
    let (top, under) = match material {
        Material::Soil if c.soil == Soil::Peat => (b.grass, b.peat),
        Material::Soil => (b.grass, b.dirt),
        Material::Sand => (b.sand, b.sand),
        Material::Gravel => (b.gravel, b.gravel),
        Material::Clay => (b.clay, b.clay),
        Material::Salt => (b.stone(Stone::RockSalt), b.stone(Stone::RockSalt)),
        // (No depth: the rock below shows.)
        Material::Rock => (b.stone(Stone::Granite), b.stone(Stone::Granite)),
    };
    (top, under, depth)
}
