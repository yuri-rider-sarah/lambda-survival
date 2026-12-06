//! The world generator: chunk generation from the planet.

use crate::feature::{self, Placer, Support};
use crate::model::Model;
use crate::planet::{CELL_SIZE, Planet};
use crate::terrain::{self, BEACH_HEIGHT};
use crate::{GENERATOR_VERSION, GenParams, NoPlayerBlocks, PlayerBlocks, WorldGenerator};
use lambda_world::{BlockPos, BlockRegistry, BlockState, ChunkColumn, ChunkPos};
use std::sync::Arc;

/// Lowest and highest ground (metres) for spawning.
const SPAWN_HEIGHTS: (f32, f32) = (BEACH_HEIGHT as f32 + 2.0, 200.0);
/// How far from the origin, in planet cells, to look for a place to spawn.
const SPAWN_SEARCH_RADIUS: i64 = 256;

#[derive(Debug, thiserror::Error)]
pub enum GeneratorError {
    #[error("world generation needs block `{0}`, which isn't defined")]
    MissingBlock(String),
    #[error("the planet data is for a world of a different size")]
    PlanetShape,
}

/// The blocks generation uses, resolved by name once, up front: adding content never
/// changes what is generated.
pub(crate) struct Palette {
    pub bedrock: BlockState,
    pub polar_ice: BlockState,
    pub rock: BlockState,
    pub dirt: BlockState,
    pub grass: BlockState,
    pub sand: BlockState,
    pub water: BlockState,
    pub oak_log: BlockState,
    pub oak_leaves: BlockState,
    /// Indexed by state.
    replaceable: Vec<bool>,
}

impl Palette {
    fn new(blocks: &BlockRegistry) -> Result<Self, GeneratorError> {
        let s = |name: &str| {
            let id = blocks.type_by_name(name).ok_or_else(|| GeneratorError::MissingBlock(name.to_owned()))?;
            Ok(blocks.block_type(id).default_state())
        };
        let log = s("oak_log")?;
        Ok(Palette {
            bedrock: s("bedrock")?,
            polar_ice: s("polar_ice")?,
            rock: s("granite")?,
            dirt: s("dirt")?,
            grass: s("grass")?,
            sand: s("sand")?,
            water: s("water")?,
            oak_log: blocks
                .with_property(log, "axis", "z")
                .ok_or_else(|| GeneratorError::MissingBlock("oak_log[axis=z]".into()))?,
            oak_leaves: s("oak_leaves")?,
            replaceable: (0..blocks.state_count())
                .map(|i| blocks.def_of(BlockState::from_raw(i as u16)).replaceable)
                .collect(),
        })
    }

    pub fn is_replaceable(&self, state: BlockState) -> bool {
        self.replaceable[state.index()]
    }

    pub fn supports(&self, support: Support, state: BlockState) -> bool {
        match support {
            Support::Soil => state == self.grass || state == self.dirt,
        }
    }
}

/// The world generator (design doc §7).
pub struct Generator {
    model: Model,
    palette: Palette,
    features: Vec<Placer>,
}

impl Generator {
    pub fn new(params: GenParams, planet: Arc<Planet>, blocks: &BlockRegistry) -> Result<Self, GeneratorError> {
        if planet.shape() != params.shape {
            return Err(GeneratorError::PlanetShape);
        }
        Ok(Generator {
            model: Model::new(params, planet),
            palette: Palette::new(blocks)?,
            features: feature::all(params.seed),
        })
    }

    pub fn planet(&self) -> &Planet {
        self.model.planet()
    }

    /// The column with the terrain pass only (golden tests check it separately: it is frozen).
    pub(crate) fn terrain(&self, pos: ChunkPos) -> ChunkColumn {
        let mut col = ChunkColumn::empty(pos);
        terrain::generate(&mut col, &self.model, &self.palette);
        col
    }

    fn column(&self, pos: ChunkPos, player: &dyn PlayerBlocks) -> ChunkColumn {
        let mut col = self.terrain(pos);
        feature::place(&mut col, &self.features, &self.model, &self.palette, player);
        col.compact();
        col.generator_version = GENERATOR_VERSION;
        col
    }
}

impl WorldGenerator for Generator {
    fn version(&self) -> u32 {
        GENERATOR_VERSION
    }

    fn generate(&self, pos: ChunkPos) -> ChunkColumn {
        self.column(pos, &NoPlayerBlocks)
    }

    fn regenerate(&self, pos: ChunkPos, player: &dyn PlayerBlocks) -> ChunkColumn {
        self.column(pos, player)
    }

    /// The land cell nearest the origin whose height suits spawning. (Placeholder until
    /// milestone 6e.)
    fn spawn_point(&self) -> BlockPos {
        let planet = self.planet();
        let (w, h) = planet.size();
        let (w, h) = (w as i64, h as i64);
        let (cx0, cy0) = (0, h / 2);
        let suits = |cx: i64, cy: i64| {
            (0..h).contains(&cy) && {
                let e = planet.cell_elevation(cx.rem_euclid(w) as usize, cy as usize);
                (SPAWN_HEIGHTS.0..=SPAWN_HEIGHTS.1).contains(&e)
            }
        };
        let found = (0..=SPAWN_SEARCH_RADIUS).find_map(|r| {
            (-r..=r)
                .flat_map(|dy| (-r..=r).map(move |dx| (dx, dy)))
                .filter(|&(dx, dy)| dx.abs().max(dy.abs()) == r)
                .find_map(|(dx, dy)| {
                    suits(cx0 + dx, cy0 + dy).then_some(((cx0 + dx).rem_euclid(w) as usize, (cy0 + dy) as usize))
                })
        });
        let (x, y) = match found {
            Some((cx, cy)) => {
                let (x, y) = planet.cell_center(cx, cy);
                (x as i32, y as i32)
            }
            None => (CELL_SIZE / 2, CELL_SIZE / 2),
        };
        BlockPos::new(x, y, self.model.surface(x, y).max(terrain::SEA_LEVEL))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z, SECTION_VOLUME};
    use lambda_world::{Content, LocalPos, WorldShape};

    struct Blocked(BlockPos, BlockState);

    impl PlayerBlocks for Blocked {
        fn get(&self, p: BlockPos) -> Option<BlockState> {
            (p == self.0).then_some(self.1)
        }
    }

    #[test]
    fn features_respect_players_blocks_and_generation_is_repeatable() {
        let content = Content::load_default().unwrap();
        let params = GenParams { seed: 11, shape: WorldShape::new(64, 32).unwrap() };
        let g = Generator::new(params, Arc::new(Planet::simulate(params).unwrap()), &content.blocks).unwrap();
        let p = &g.palette;
        // A trunk base: a log on grass.
        let (col, base) = (0..64)
            .flat_map(|x| (-12..12).map(move |y| ChunkPos::new(x, y)))
            .find_map(|pos| {
                let col = g.generate(pos);
                let base = (0..CHUNK_SIZE as u8)
                    .flat_map(|x| (0..CHUNK_SIZE as u8).map(move |y| (x, y)))
                    .flat_map(|(x, y)| (MIN_Z + 1..MAX_Z).map(move |z| LocalPos::new(x, y, z)))
                    .find(|&l| col.get(l) == p.oak_log && col.get(LocalPos::new(l.x, l.y, l.z - 1)) == p.grass)?;
                Some((col, base))
            })
            .expect("a tree somewhere");
        let origin = col.pos().origin(0);
        let world = |l: LocalPos| BlockPos::new(origin.x + l.x as i32, origin.y + l.y as i32, l.z);
        let ground = LocalPos::new(base.x, base.y, base.z - 1);

        let same = g.generate(col.pos());
        assert!(
            col.sections().iter().zip(same.sections()).all(|(a, b)| (0..SECTION_VOLUME).all(|i| a.get(i) == b.get(i)))
        );
        // Player's blocks that don't matter change nothing; ones in the way, or under it, refuse it.
        let unrelated = g.regenerate(col.pos(), &Blocked(world(base).offset(0, 0, 40), p.rock));
        assert_eq!(unrelated.get(base), p.oak_log);
        for (at, state) in [(world(base), p.rock), (world(ground), BlockState::AIR), (world(ground), p.rock)] {
            let refused = g.regenerate(col.pos(), &Blocked(at, state));
            assert_eq!(refused.get(base), BlockState::AIR, "{at} {state:?}");
        }
        assert_eq!(
            g.regenerate(col.pos(), &Blocked(world(ground), p.dirt)).get(base),
            p.oak_log,
            "dirt still supports"
        );
    }
}
