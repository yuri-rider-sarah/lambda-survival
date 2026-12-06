//! A cheap generator for tests: rolling hills, a sea, polar walls, and nothing that needs a
//! planet. Not for real worlds.

use crate::{GenParams, PlayerBlocks, WorldGenerator};
use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z};
use lambda_world::{BlockPos, BlockState, ChunkColumn, ChunkPos, Content, LocalPos};
use std::f64::consts::TAU;

/// Version recorded in the columns it makes.
const VERSION: u32 = 1;
const SEA_LEVEL: i32 = 0;
/// Where new players appear: the block their feet are in, above the hills.
const SPAWN: BlockPos = BlockPos::new(16, 16, 40);
/// Width of the polar wall, in blocks.
const WALL_WIDTH: i32 = 32;

struct Palette {
    bedrock: BlockState,
    polar_ice: BlockState,
    rock: BlockState,
    dirt: BlockState,
    grass: BlockState,
    sand: BlockState,
    water: BlockState,
}

pub struct Hills {
    params: GenParams,
    b: Palette,
    phase: [f64; 4],
}

impl Hills {
    pub fn new(params: GenParams, content: &Content) -> Self {
        let r = &content.blocks;
        let s = |n| r.default_state_of(n);
        let b = Palette {
            bedrock: s("bedrock"),
            polar_ice: s("polar_ice"),
            rock: s("granite"),
            dirt: s("dirt"),
            grass: s("grass"),
            sand: s("sand"),
            water: s("water"),
        };
        // Seed-dependent phases (splitmix64) so different seeds differ.
        let mut x = params.seed;
        let phase = std::array::from_fn(|_| {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) as f64 / u64::MAX as f64 * TAU
        });
        Self { params, b, phase }
    }

    /// Terrain height, periodic in X so the world wraps seamlessly.
    fn height(&self, x: i32, y: i32) -> i32 {
        let c = self.params.shape.circumference_blocks() as f64;
        let a = x as f64 / c * TAU; // angle around the cylinder
        let y = y as f64;
        let p = &self.phase;
        let h = 12.0 * libm::sin(a * 149.0 + p[0]) * libm::cos(y / 61.0 + p[1])
            + 6.0 * libm::sin(a * 853.0 + p[2])
            + 5.0 * libm::sin(y / 23.0 + p[3])
            + 4.0;
        h.round() as i32
    }
}

impl WorldGenerator for Hills {
    fn version(&self) -> u32 {
        VERSION
    }

    fn regenerate(&self, pos: ChunkPos, _: &dyn PlayerBlocks) -> ChunkColumn {
        self.generate(pos)
    }

    fn spawn_point(&self) -> BlockPos {
        SPAWN
    }

    fn generate(&self, pos: ChunkPos) -> ChunkColumn {
        let mut col = ChunkColumn::empty(pos);
        let shape = self.params.shape;
        let origin = pos.origin(0);
        let b = &self.b;

        // Fill whole sections of rock below the lowest possible surface for speed.
        let solid_sections = ((-40 - MIN_Z) / CHUNK_SIZE) as usize;
        for s in &mut col.sections_mut()[..solid_sections] {
            s.fill(b.rock);
        }
        let first_z = MIN_Z + solid_sections as i32 * CHUNK_SIZE;

        for ly in 0..CHUNK_SIZE as u8 {
            let y = origin.y + ly as i32;
            let polar = y < shape.min_block_y() + WALL_WIDTH || y >= shape.max_block_y() - WALL_WIDTH;
            for lx in 0..CHUNK_SIZE as u8 {
                let x = origin.x + lx as i32;
                col.set_natural(LocalPos::new(lx, ly, MIN_Z), b.bedrock);
                if polar {
                    for z in first_z..MAX_Z {
                        col.set_natural(LocalPos::new(lx, ly, z), b.polar_ice);
                    }
                    continue;
                }
                let h = self.height(x, y);
                let beach = h <= SEA_LEVEL + 1;
                for z in first_z..=h.max(SEA_LEVEL) {
                    let state = if z > h {
                        b.water
                    } else if z == h {
                        if beach { b.sand } else { b.grass }
                    } else if z >= h - 3 {
                        if beach { b.sand } else { b.dirt }
                    } else {
                        b.rock
                    };
                    col.set_natural(LocalPos::new(lx, ly, z), state);
                }
            }
        }
        col.compact();
        col.generator_version = VERSION;
        col
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;
    use lambda_world::coords::SECTION_VOLUME;

    #[test]
    fn deterministic_and_wraps() {
        let content = Content::load_default().unwrap();
        let shape = WorldShape::new(2048, 32).unwrap();
        let g = Hills::new(GenParams { seed: 7, shape }, &content);
        let a = g.generate(ChunkPos::new(3, 2));
        let b = g.generate(ChunkPos::new(3, 2));
        for (sa, sb) in a.sections().iter().zip(b.sections()) {
            assert!((0..SECTION_VOLUME).all(|i| sa.get(i) == sb.get(i)));
        }
        let c = shape.circumference_blocks();
        for y in -50..50 {
            assert_eq!(g.height(0, y), g.height(c, y));
            assert!((g.height(c - 1, y) - g.height(0, y)).abs() <= 2, "no cliff at the seam");
        }
        assert_eq!(a.generator_version, VERSION);
    }
}
