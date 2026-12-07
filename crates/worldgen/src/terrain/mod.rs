//! The `terrain` pass: rock, sediment, soil, water and the polar walls, from the model's
//! columns.

mod strata;

use crate::generator::Palette;
use crate::model::{Column, Model, Water};
use crate::planet::Soil;
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockState, ChunkColumn, LocalPos};
pub(crate) use strata::Strata;

/// Desert ground gentler than this (rise over run) is sand; steeper, gravel.
const DUNE_SLOPE: f32 = 0.3;
/// Desert ground steeper than this is bare rock.
const DESERT_ROCK_SLOPE: f32 = 0.6;
/// Thickness of the sea or lake floor's sediment, in blocks.
const FLOOR_DEPTH: i32 = 3;
/// Sea deeper than this (metres) has a floor of clay rather than sand.
const SAND_FLOOR_DEPTH: i32 = 15;

pub(crate) fn generate(col: &mut ChunkColumn, model: &Model, strata: &Strata, b: &Palette) {
    let columns = model.columns(col.pos());
    let origin = col.pos().origin(0);
    let n = CHUNK_SIZE as usize;
    let profiles: Vec<Profile> = columns
        .iter()
        .enumerate()
        .map(|(k, c)| Profile::new(c, strata, origin.x + (k % n) as i32, origin.y + (k / n) as i32, b))
        .collect();

    // Whole sections of one rock where every column has it, from the bottom up.
    let basement = |c: &Column| if c.polar { b.polar_ice } else { strata.basement(c.rock, b) };
    let fill = basement(&columns[0]);
    let top_of_fill = if columns.iter().all(|c| basement(c) == fill) {
        profiles
            .iter()
            .zip(&columns)
            .map(|(p, c)| if c.polar { MAX_Z } else { p.basement_top() })
            .min()
            .unwrap_or(MIN_Z)
    } else {
        MIN_Z
    };
    let mut first_z = MIN_Z;
    for (i, s) in col.sections_mut().iter_mut().enumerate() {
        let (bottom, top) = (MIN_Z + i as i32 * CHUNK_SIZE, MIN_Z + (i as i32 + 1) * CHUNK_SIZE);
        if i > 0 && top <= top_of_fill {
            s.fill(fill);
            first_z = top;
        } else if bottom > MIN_Z {
            break;
        }
    }

    for (k, (c, p)) in columns.iter().zip(&profiles).enumerate() {
        let local = |z| LocalPos::new((k % n) as u8, (k / n) as u8, z);
        col.set_natural(local(MIN_Z), b.bedrock);
        for z in first_z.max(MIN_Z + 1)..MAX_Z {
            let state = if c.polar {
                b.polar_ice
            } else if z < c.ground {
                p.ground_at(z, strata, b)
            } else if z < c.water {
                b.water
            } else {
                break;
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
    strata: strata::ColumnStrata,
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
            strata: strata.column(c.rock, x, y),
        }
    }

    /// The lowest height above the basement.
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
            strata.at(&self.strata, z, b)
        }
    }
}

/// The column's top block, the blocks under it and their depth.
fn surface(c: &Column, b: &Palette) -> (BlockState, BlockState, i32) {
    match c.body {
        Water::Sea if c.water - c.ground > SAND_FLOOR_DEPTH => return (b.clay, b.clay, FLOOR_DEPTH),
        Water::Sea => return (b.sand, b.sand, FLOOR_DEPTH),
        Water::Lake => return (b.clay, b.clay, FLOOR_DEPTH),
        Water::River => return (b.gravel, b.gravel, FLOOR_DEPTH),
        Water::None => {}
    }
    if c.beach {
        return (b.sand, b.sand, 4);
    }
    match c.soil {
        // The dry edge of the sea or a lake (whose cells have no soil): its shore.
        Soil::None => (b.sand, b.sand, 4),
        // No soil: the rock shows.
        Soil::Rocky => (b.rock, b.rock, 0),
        Soil::Desert if c.slope < DUNE_SLOPE => (b.sand, b.sand, 4),
        Soil::Desert if c.slope < DESERT_ROCK_SLOPE => (b.gravel, b.gravel, 1),
        Soil::Desert => (b.rock, b.rock, 0),
        Soil::Tundra | Soil::Alluvial => (b.grass, b.dirt, 2),
        Soil::Peat | Soil::Savanna | Soil::Podzol | Soil::BrownEarth => (b.grass, b.dirt, 3),
        Soil::Chernozem => (b.grass, b.dirt, 4),
        Soil::Laterite => (b.grass, b.dirt, 5),
    }
}

/// Alluvium: beds of gravel, sand and clay.
fn sediment(z: i32, b: &Palette) -> BlockState {
    [b.sand, b.gravel, b.sand, b.clay][(z.rem_euclid(8) / 2) as usize]
}
