//! The `terrain` pass: ground, rock, soil, sea and the polar walls.
//!
//! Placeholder shape until milestone 6c (rock strata, rivers and lakes come then).

use crate::generator::Palette;
use crate::model::Model;
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{ChunkColumn, LocalPos};

/// Height of the sea's surface: water fills the blocks below it, down to the ground.
pub(crate) const SEA_LEVEL: i32 = 0;
/// Depth of the soil (or sand) under the surface, in blocks, including the top block.
const SOIL_DEPTH: i32 = 4;
/// Ground whose surface is at most this high (in metres) is beach: sand rather than grass.
pub(crate) const BEACH_HEIGHT: i32 = SEA_LEVEL + 2;

pub(crate) fn generate(col: &mut ChunkColumn, model: &Model, b: &Palette) {
    let origin = col.pos().origin(0);
    let n = CHUNK_SIZE as usize;
    let mut heights = vec![0; n * n];
    let mut polar = [false; CHUNK_SIZE as usize];
    let mut lowest_rock = MAX_Z;
    for ly in 0..n {
        let y = origin.y + ly as i32;
        polar[ly] = model.is_polar(y);
        for lx in 0..n {
            let h = model.surface(origin.x + lx as i32, y);
            heights[ly * n + lx] = h;
            if !polar[ly] {
                lowest_rock = lowest_rock.min(h - SOIL_DEPTH);
            }
        }
    }

    // Whole sections of rock (or ice) where every column has them, above the bedrock layer.
    let all_polar = polar.iter().all(|&p| p);
    let any_polar = polar.iter().any(|&p| p);
    let fill = if all_polar { b.polar_ice } else { b.rock };
    let top_of_fill = if all_polar {
        MAX_Z
    } else if any_polar {
        MIN_Z
    } else {
        lowest_rock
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

    for ly in 0..n {
        for lx in 0..n {
            let p = |z| LocalPos::new(lx as u8, ly as u8, z);
            col.set_natural(p(MIN_Z), b.bedrock);
            let start = first_z.max(MIN_Z + 1);
            if polar[ly] {
                for z in start..MAX_Z {
                    col.set_natural(p(z), b.polar_ice);
                }
                continue;
            }
            let h = heights[ly * n + lx];
            let beach = h <= BEACH_HEIGHT;
            for z in start..h.max(SEA_LEVEL) {
                let state = if z >= h {
                    b.water
                } else if z == h - 1 && !beach {
                    b.grass
                } else if z >= h - SOIL_DEPTH {
                    if beach { b.sand } else { b.dirt }
                } else {
                    b.rock
                };
                col.set_natural(p(z), state);
            }
        }
    }
}
