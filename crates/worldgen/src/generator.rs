//! The world generator: chunk generation from the planet.

use crate::caves::{self, Cave};
use crate::feature::{self, Placer, Support};
use crate::model::{Area, Model, Water};
use crate::planet::{CELL_SIZE, Planet};
use crate::rock::{Fill, MINERALS, Stone};
use crate::terrain::{self, Exposures};
use crate::{GENERATOR_VERSION, GenParams, NoPlayerBlocks, PlayerBlocks, WorldGenerator};
use lambda_world::{BlockPos, BlockRegistry, BlockState, ChunkColumn, ChunkPos};
use std::sync::Arc;

/// Lowest and highest ground (metres) for spawning.
const SPAWN_HEIGHTS: (f32, f32) = (4.0, 200.0);
/// How far from the origin, in planet cells, to look for a place to spawn.
const SPAWN_SEARCH_RADIUS: i64 = 256;

#[derive(Debug, thiserror::Error)]
pub enum GeneratorError {
    #[error("world generation needs block `{0}`, which isn't defined")]
    MissingBlock(String),
    #[error("the planet data is for a world of a different size")]
    PlanetShape,
}

/// The blocks of ores and other deposits, for tools that look for them.
pub const DEPOSITS: [&str; 24] = [
    "coal",
    "ironstone",
    "banded_iron",
    "bog_iron",
    "gold_gravel",
    "tin_gravel",
    "flinty_limestone",
    "flint_gravel",
    "obsidian",
    "rock_salt",
    "gypsum",
    "fireclay",
    "bauxite",
    "peat",
    "gossan",
    "malachite",
    "hematite",
    "copper_ore",
    "galena",
    "sphalerite",
    "cinnabar",
    "gold_quartz",
    "quartz",
    "amethyst",
];

/// The surface of a block column.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Surface {
    /// Ground blocks are those below this height.
    pub ground: i32,
    /// Water fills the blocks from the ground up to below this (none if it isn't above).
    pub water: i32,
    pub body: Water,
    /// In a polar ice wall.
    pub polar: bool,
    /// The ground's top block (under any water).
    pub block: BlockState,
}

/// The surfaces of a rectangle of block columns (see [`Generator::surfaces`]).
pub struct Surfaces<'a> {
    generator: &'a Generator,
    area: Area<'a>,
    /// Added to X to bring it into the area's frame.
    shift: i32,
}

impl Surfaces<'_> {
    /// The surface of a column of the rectangle.
    pub fn get(&self, x: i32, y: i32) -> Surface {
        let shifted = x + self.shift;
        let c = self.area.column(shifted, y);
        let g = self.generator;
        let canonical_x = g.model.params().shape.wrap_block_x(shifted);
        let block = terrain::top_block(&c, (canonical_x, y), &self.area, &g.palette);
        Surface { ground: c.ground, water: c.water, body: c.body, polar: c.polar, block }
    }
}

/// The blocks generation uses, resolved by name once, up front: adding content never
/// changes what is generated.
pub(crate) struct Palette {
    pub bedrock: BlockState,
    pub polar_ice: BlockState,
    pub dirt: BlockState,
    pub grass: BlockState,
    pub sand: BlockState,
    pub gravel: BlockState,
    pub clay: BlockState,
    pub peat: BlockState,
    pub bog_iron: BlockState,
    pub bauxite: BlockState,
    pub gold_gravel: BlockState,
    pub tin_gravel: BlockState,
    pub flint_gravel: BlockState,
    pub water: BlockState,
    pub oak_log: BlockState,
    pub oak_leaves: BlockState,
    pub weathered_basalt: BlockState,
    pub quartz: BlockState,
    pub amethyst: BlockState,
    /// The ore of each of [`MINERALS`], and what is left of it near the ground.
    minerals: [(BlockState, BlockState); MINERALS.len()],
    /// Indexed by [`Stone`].
    stones: [BlockState; Stone::ALL.len()],
    /// Indexed by state.
    replaceable: Vec<bool>,
    /// The place in [`DEPOSITS`] of each state's block, indexed by state.
    deposits: Vec<Option<u8>>,
}

impl Palette {
    fn new(blocks: &BlockRegistry) -> Result<Self, GeneratorError> {
        let s = |name: &str| {
            let id = blocks.type_by_name(name).ok_or_else(|| GeneratorError::MissingBlock(name.to_owned()))?;
            Ok(blocks.block_type(id).default_state())
        };
        let mut deposits = vec![None; blocks.state_count()];
        for (k, name) in DEPOSITS.iter().enumerate() {
            for state in blocks.block_type(blocks.type_of(s(name)?)).states() {
                deposits[state.index()] = Some(k as u8);
            }
        }
        let mut minerals = [(BlockState::AIR, BlockState::AIR); MINERALS.len()];
        for (blocks, mineral) in minerals.iter_mut().zip(&MINERALS) {
            *blocks = (s(mineral.ore)?, s(mineral.weathered)?);
        }
        let log = s("oak_log")?;
        let mut stones = [BlockState::AIR; Stone::ALL.len()];
        for stone in Stone::ALL {
            stones[stone as usize] = s(stone.block())?;
        }
        Ok(Palette {
            bedrock: s("bedrock")?,
            polar_ice: s("polar_ice")?,
            dirt: s("dirt")?,
            grass: s("grass")?,
            sand: s("sand")?,
            gravel: s("gravel")?,
            clay: s("clay")?,
            peat: s("peat")?,
            bog_iron: s("bog_iron")?,
            bauxite: s("bauxite")?,
            gold_gravel: s("gold_gravel")?,
            tin_gravel: s("tin_gravel")?,
            flint_gravel: s("flint_gravel")?,
            water: s("water")?,
            oak_log: blocks
                .with_property(log, "axis", "z")
                .ok_or_else(|| GeneratorError::MissingBlock("oak_log[axis=z]".into()))?,
            oak_leaves: s("oak_leaves")?,
            weathered_basalt: s("weathered_basalt")?,
            quartz: s("quartz")?,
            amethyst: s("amethyst")?,
            minerals,
            stones,
            deposits,
            replaceable: (0..blocks.state_count())
                .map(|i| blocks.def_of(BlockState::from_raw(i as u16)).replaceable)
                .collect(),
        })
    }

    pub fn fill(&self, fill: Fill) -> BlockState {
        match fill {
            Fill::Open => BlockState::AIR,
            Fill::Quartz => self.quartz,
            Fill::Crystal => self.amethyst,
            Fill::Ore { mineral, weathered: false } => self.minerals[mineral].0,
            Fill::Ore { mineral, weathered: true } => self.minerals[mineral].1,
        }
    }

    pub fn stone(&self, stone: Stone) -> BlockState {
        self.stones[stone as usize]
    }

    /// The block of a stone in the ground. Weathering changes the look of dark volcanic rock
    /// most (its iron rusts and its glass breaks down); only basalt has a block of its own for it.
    pub fn rock(&self, stone: Stone, weathered: bool) -> BlockState {
        if weathered && stone == Stone::Basalt { self.weathered_basalt } else { self.stone(stone) }
    }

    /// The deposit a block is of, as its place in [`DEPOSITS`].
    pub fn deposit(&self, state: BlockState) -> Option<u8> {
        self.deposits[state.index()]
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

    /// The surface of a block column as the terrain pass makes it (for tools such as the map
    /// viewer; features such as trees aren't included).
    pub fn surface(&self, x: i32, y: i32) -> Surface {
        self.surfaces(x, y, x + 1, y + 1).get(x, y)
    }

    /// The surfaces of the block columns from `(x0, y0)` up to `(x1, y1)` (the end excluded),
    /// read together: far cheaper per column than [`surface`](Self::surface) for many
    /// columns. X needn't be canonical.
    pub fn surfaces(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Surfaces<'_> {
        let shift = self.model.params().shape.wrap_block_x(x0) - x0;
        Surfaces { generator: self, area: self.model.area(x0 + shift, y0, x1 + shift, y1), shift }
    }

    /// The deposits that show on the surface of a chunk (canonical, inside the world), several
    /// times faster than by generating it.
    pub fn exposed(&self, pos: ChunkPos) -> Exposures {
        let (o, size) = (pos.origin(0), lambda_world::coords::CHUNK_SIZE);
        let margin = caves::MARGIN;
        let area = self.model.area(o.x - margin, o.y - margin, o.x + size + margin, o.y + size + margin);
        terrain::exposed(pos, &area, &self.palette)
    }

    /// The caves of a chunk (canonical, inside the world), by block column.
    pub fn caves(&self, pos: ChunkPos) -> Vec<Cave> {
        let (o, size, margin) = (pos.origin(0), lambda_world::coords::CHUNK_SIZE, caves::MARGIN);
        let area = self.model.area(o.x - margin, o.y - margin, o.x + size + margin, o.y + size + margin);
        caves::find(pos, &area)
    }

    /// The column with the terrain pass only (golden tests check it separately: it is frozen).
    #[cfg(test)]
    pub(crate) fn terrain(&self, pos: ChunkPos) -> ChunkColumn {
        let o = pos.origin(0);
        let area = {
            let (size, margin) = (lambda_world::coords::CHUNK_SIZE, caves::MARGIN);
            self.model.area(o.x - margin, o.y - margin, o.x + size + margin, o.y + size + margin)
        };
        let mut col = ChunkColumn::empty(pos);
        terrain::generate(&mut col, &area, &self.palette);
        col
    }

    fn column(&self, pos: ChunkPos, player: &dyn PlayerBlocks) -> ChunkColumn {
        let o = pos.origin(0);
        let margin = feature::max_margin(&self.features) + caves::MARGIN;
        let size = lambda_world::coords::CHUNK_SIZE;
        let area = self.model.area(o.x - margin, o.y - margin, o.x + size + margin, o.y + size + margin);
        let mut col = ChunkColumn::empty(pos);
        terrain::generate(&mut col, &area, &self.palette);
        feature::place(&mut col, &self.features, &area, &self.palette, player);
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

    /// The land cell nearest the origin whose height suits spawning (outside polar walls).
    /// (Placeholder until milestone 6e.)
    fn spawn_point(&self) -> BlockPos {
        let planet = self.planet();
        let shape = planet.shape();
        let (w, h) = planet.size();
        let (w, h) = (w as i64, h as i64);
        let (cx0, cy0) = (0, h / 2);
        let min_y = shape.min_block_y() + crate::model::POLAR_WALL_WIDTH;
        let max_y = shape.max_block_y() - crate::model::POLAR_WALL_WIDTH;
        let suits = |cx: i64, cy: i64| {
            if !(0..h).contains(&cy) {
                return false;
            }
            let wcx = cx.rem_euclid(w) as usize;
            let (_, y) = planet.cell_center(wcx, cy as usize);
            if (y as i32) < min_y || (y as i32) >= max_y {
                return false;
            }
            let e = planet.cell(wcx, cy as usize).elevation;
            (SPAWN_HEIGHTS.0..=SPAWN_HEIGHTS.1).contains(&e)
        };
        // Walk only the perimeter of each Chebyshev ring (O(R²) instead of O(R³)).
        let found = (0..=SPAWN_SEARCH_RADIUS).find_map(|r| {
            let check = |dx: i64, dy: i64| {
                suits(cx0 + dx, cy0 + dy).then_some(((cx0 + dx).rem_euclid(w) as usize, (cy0 + dy) as usize))
            };
            if r == 0 {
                return check(0, 0);
            }
            for dx in -r..=r {
                if let Some(p) = check(dx, -r).or_else(|| check(dx, r)) {
                    return Some(p);
                }
            }
            for dy in -r + 1..r {
                if let Some(p) = check(-r, dy).or_else(|| check(r, dy)) {
                    return Some(p);
                }
            }
            None
        });
        let (x, y) = match found {
            Some((cx, cy)) => {
                let (x, y) = planet.cell_center(cx, cy);
                (x as i32, y as i32)
            }
            None => (CELL_SIZE / 2, 0),
        };
        let c = self.model.column(x, y);
        BlockPos::new(shape.wrap_block_x(x), y, c.ground.max(c.water))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::Exposure;
    use lambda_world::coords::{CHUNK_SIZE, MAX_Z, MIN_Z, SECTION_VOLUME};
    use lambda_world::{Content, LocalPos, WorldShape};

    #[test]
    fn exposed_deposits_are_those_of_the_blocks() {
        let content = Content::load_default().unwrap();
        let params = GenParams { seed: 3, shape: WorldShape::new(256, 128).unwrap() };
        let g = Generator::new(params, Arc::new(Planet::simulate(params).unwrap()), &content.blocks).unwrap();
        let water = g.palette.water;
        let mut found = 0;
        for pos in (0..400).map(|k| ChunkPos::new(k * 37 % 256, k * 23 % 120 - 60)) {
            let exposed = g.exposed(pos).blocks;
            if exposed.is_empty() && pos.x % 8 != 0 {
                continue;
            }
            let col = g.terrain(pos);
            let o = pos.origin(0);
            let surfaces = g.surfaces(o.x, o.y, o.x + CHUNK_SIZE, o.y + CHUNK_SIZE);
            let mut expected = Vec::new();
            // (The chunk's edges aside, whose neighbours are other chunks'.)
            let inner = 1..CHUNK_SIZE - 1;
            for (x, y) in inner.clone().flat_map(|y| inner.clone().map(move |x| (x, y))) {
                let at = |x: i32, y: i32, z: i32| col.get(LocalPos::new(x as u8, y as u8, z));
                for z in MIN_Z + 1..MAX_Z - 1 {
                    let Some(deposit) = g.palette.deposit(at(x, y, z)) else { continue };
                    // (Above the ground: not those to a cave.)
                    let faces = [(0, 0, 1), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0)]
                        .into_iter()
                        .filter(|&(dx, dy, dz)| z + dz >= surfaces.get(o.x + x + dx, o.y + y + dy).ground);
                    let faces: Vec<_> = faces.map(|(dx, dy, dz)| at(x + dx, y + dy, z + dz)).collect();
                    let dry = faces.contains(&BlockState::AIR);
                    if dry || faces.contains(&water) {
                        expected.push(Exposure { x: o.x + x, y: o.y + y, z, deposit, under_water: !dry });
                    }
                }
            }
            let inside =
                |e: &&Exposure| inner.contains(&(e.x & (CHUNK_SIZE - 1))) && inner.contains(&(e.y & (CHUNK_SIZE - 1)));
            let exposed: Vec<Exposure> = exposed.iter().filter(inside).copied().collect();
            assert_eq!(exposed, expected, "{pos:?}");
            found += expected.len();
        }
        assert!(found > 100, "{found}");
    }

    #[test]
    fn caves_are_the_same_block_by_block_and_keep_water_out() {
        let content = Content::load_default().unwrap();
        let params = GenParams { seed: 3, shape: WorldShape::new(256, 128).unwrap() };
        let g = Generator::new(params, Arc::new(Planet::simulate(params).unwrap()), &content.blocks).unwrap();
        let (b, size) = (&g.palette, CHUNK_SIZE);
        let (mut open, mut compared) = (0, 0);
        for pos in (0..300).map(|k| ChunkPos::new(k * 37 % 256, k * 23 % 120 - 60)) {
            let col = g.terrain(pos);
            let o = pos.origin(0);
            let m = caves::MARGIN;
            let area = g.model.area(o.x - m, o.y - m, o.x + size + m, o.y + size + m);
            for (x, y) in (1..size - 1).flat_map(|y| (1..size - 1).map(move |x| (x, y))) {
                let at = |x: i32, y: i32, z: i32| col.get(LocalPos::new(x as u8, y as u8, z));
                let c = area.column(o.x + x, o.y + y);
                for z in MIN_Z + 1..c.ground {
                    if at(x, y, z) == BlockState::AIR {
                        open += 1;
                        let around = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1)];
                        let wet = around.iter().any(|&(dx, dy, dz)| at(x + dx, y + dy, z + dz) == b.water);
                        assert!(!wet, "a cave beside water at {}, {}, {z}", o.x + x, o.y + y);
                    }
                    // (Point by point is slow: a few.)
                    if (x * 7 + y * 13 + z).rem_euclid(97) == 0 && z > -320 {
                        let fill = caves::at(&area, &c, (o.x + x, o.y + y, z), b);
                        assert!(fill.is_none_or(|f| f == at(x, y, z)), "{pos:?} {x}, {y}, {z}");
                        assert!(fill == Some(BlockState::AIR) || at(x, y, z) != BlockState::AIR);
                        compared += fill.is_some() as u32;
                    }
                }
            }
        }
        assert!(open > 1000 && compared > 100, "{open} {compared}");
    }

    struct Blocked(BlockPos, BlockState);

    impl PlayerBlocks for Blocked {
        fn get(&self, p: BlockPos) -> Option<BlockState> {
            (p == self.0).then_some(self.1)
        }
    }

    #[test]
    fn features_respect_players_blocks_and_generation_is_repeatable() {
        let content = Content::load_default().unwrap();
        let params = GenParams { seed: 11, shape: WorldShape::new(256, 128).unwrap() };
        let g = Generator::new(params, Arc::new(Planet::simulate(params).unwrap()), &content.blocks).unwrap();
        let p = &g.palette;
        // A trunk base: a log on grass.
        let (col, base) = (0..64)
            .flat_map(|x| (-48..48).map(move |y| ChunkPos::new(x * 4, y)))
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
        let unrelated = g.regenerate(col.pos(), &Blocked(world(base).offset(0, 0, 40), p.stone(Stone::Granite)));
        assert_eq!(unrelated.get(base), p.oak_log);
        for (at, state) in [
            (world(base), p.stone(Stone::Granite)),
            (world(ground), BlockState::AIR),
            (world(ground), p.stone(Stone::Granite)),
        ] {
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
