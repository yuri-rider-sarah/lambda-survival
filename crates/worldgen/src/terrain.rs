//! The `terrain` pass: rock, sediment, soil, water and the polar walls, from the model's
//! columns.

use crate::generator::Palette;
use crate::model::{Area, Column, ColumnStrata, Cover, Material, Stone, Strata};
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockState, ChunkColumn, LocalPos};

pub(crate) fn generate(col: &mut ChunkColumn, area: &Area<'_>, b: &Palette) {
    let strata = area.strata();
    let columns = area.chunk_columns(col.pos());
    let origin = col.pos().origin(0);
    let n = CHUNK_SIZE as usize;
    let profiles: Vec<Option<Profile>> = columns
        .iter()
        .enumerate()
        .map(|(k, c)| {
            (!c.polar).then(|| Profile::new(c, strata, origin.x + (k % n) as i32, origin.y + (k / n) as i32, b))
        })
        .collect();

    // Whole sections of one rock (or polar ice) from the bottom up, where every column shares it.
    let basement = |c: &Column| if c.polar { b.polar_ice } else { b.stone(strata.basement(c.rock)) };
    let fill = basement(&columns[0]);
    let top_of_fill = if columns.iter().all(|c| basement(c) == fill) {
        profiles
            .iter()
            .zip(&columns)
            .map(|(p, c)| match p {
                Some(p) => p.basement_top(),
                None if c.polar => MAX_Z,
                None => MIN_Z,
            })
            .min()
            .unwrap_or(MIN_Z)
    } else {
        MIN_Z
    };
    let mut first_z = MIN_Z;
    for (i, s) in col.sections_mut().iter_mut().enumerate() {
        let top = MIN_Z + (i as i32 + 1) * CHUNK_SIZE;
        if top <= top_of_fill {
            s.fill(fill);
            first_z = top;
        } else {
            break;
        }
    }

    for (k, (c, p)) in columns.iter().zip(&profiles).enumerate() {
        let local = |z| LocalPos::new((k % n) as u8, (k / n) as u8, z);
        col.set_natural(local(MIN_Z), b.bedrock);
        for z in first_z.max(MIN_Z + 1)..MAX_Z {
            let state = match p {
                None => b.polar_ice,
                Some(p) if z < c.ground => p.ground_at(z, strata, b),
                Some(_) if z < c.water => b.water,
                Some(_) => break,
            };
            col.set_natural(local(z), state);
        }
    }
}

/// The ground's top block of a column (as [`generate`] makes it).
pub(crate) fn top_block(c: &Column, x: i32, y: i32, strata: &Strata, b: &Palette) -> BlockState {
    if c.polar {
        return b.polar_ice;
    }
    Profile::new(c, strata, x, y, b).ground_at(c.ground - 1, strata, b)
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
    strata: ColumnStrata,
}

impl Profile {
    fn new(c: &Column, strata: &Strata, x: i32, y: i32, b: &Palette) -> Self {
        let (top, under, depth) = surface(c, b);
        let soil_bottom = c.ground - depth;
        Profile {
            ground: c.ground,
            top,
            under,
            soil_bottom,
            sediment_bottom: soil_bottom - c.sediment,
            weathered_bottom: c.ground - c.weathered_depth(),
            strata: strata.column(c.rock, x, y),
        }
    }

    /// The lowest height above the uniform basement.
    fn basement_top(&self) -> i32 {
        self.strata.base(self.sediment_bottom)
    }

    /// The ground's block at height `z` (below the ground's top).
    fn ground_at(&self, z: i32, strata: &Strata, b: &Palette) -> BlockState {
        if z == self.ground - 1 && self.soil_bottom < self.ground {
            self.top
        } else if z >= self.soil_bottom {
            self.under
        } else if z >= self.sediment_bottom {
            sediment(z, b)
        } else {
            b.rock(strata.at(&self.strata, z), z >= self.weathered_bottom)
        }
    }
}

/// The column's top block, the blocks under it and their depth.
fn surface(c: &Column, b: &Palette) -> (BlockState, BlockState, i32) {
    let Cover { material, depth } = c.cover();
    let (top, under) = match material {
        Material::Soil => (b.grass, b.dirt),
        Material::Sand => (b.sand, b.sand),
        Material::Gravel => (b.gravel, b.gravel),
        Material::Clay => (b.clay, b.clay),
        // (No depth: the rock below shows.)
        Material::Rock => (b.stone(Stone::Granite), b.stone(Stone::Granite)),
    };
    (top, under, depth)
}

/// Alluvium: beds of gravel, sand and clay.
fn sediment(z: i32, b: &Palette) -> BlockState {
    [b.sand, b.gravel, b.sand, b.clay][(z.rem_euclid(8) / 2) as usize]
}
