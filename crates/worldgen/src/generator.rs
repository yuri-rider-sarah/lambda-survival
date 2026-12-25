//! The world generator: chunk generation from the planet.

use crate::feature::{self, Placer, Support};
use crate::model::{Area, Model, Water};
use crate::planet::{CELL_SIZE, Planet};
use crate::rock::Stone;
use crate::terrain;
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
    pub water: BlockState,
    pub oak_log: BlockState,
    pub oak_leaves: BlockState,
    pub weathered_basalt: BlockState,
    /// Indexed by [`Stone`].
    stones: [BlockState; Stone::ALL.len()],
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
            water: s("water")?,
            oak_log: blocks
                .with_property(log, "axis", "z")
                .ok_or_else(|| GeneratorError::MissingBlock("oak_log[axis=z]".into()))?,
            oak_leaves: s("oak_leaves")?,
            weathered_basalt: s("weathered_basalt")?,
            stones,
            replaceable: (0..blocks.state_count())
                .map(|i| blocks.def_of(BlockState::from_raw(i as u16)).replaceable)
                .collect(),
        })
    }

    pub fn stone(&self, stone: Stone) -> BlockState {
        self.stones[stone as usize]
    }

    /// The block of a stone in the ground. Weathering changes the look of dark volcanic rock
    /// most (its iron rusts and its glass breaks down); only basalt has a block of its own for it.
    pub fn rock(&self, stone: Stone, weathered: bool) -> BlockState {
        if weathered && stone == Stone::Basalt { self.weathered_basalt } else { self.stone(stone) }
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

    /// The column with the terrain pass only (golden tests check it separately: it is frozen).
    #[cfg(test)]
    pub(crate) fn terrain(&self, pos: ChunkPos) -> ChunkColumn {
        let o = pos.origin(0);
        let area =
            self.model.area(o.x, o.y, o.x + lambda_world::coords::CHUNK_SIZE, o.y + lambda_world::coords::CHUNK_SIZE);
        let mut col = ChunkColumn::empty(pos);
        terrain::generate(&mut col, &area, &self.palette);
        col
    }

    fn column(&self, pos: ChunkPos, player: &dyn PlayerBlocks) -> ChunkColumn {
        let o = pos.origin(0);
        let margin = feature::max_margin(&self.features);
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

#[cfg(test)]
mod reports {
    use super::*;
    use lambda_world::{Content, WorldShape};

    /// Which rocks show on dry land, over a few worlds, beside the Earth's shares, which they
    /// should come near (design doc §7, Scale); and which show in each rock province.
    #[test]
    #[ignore = "a report; run with --release --ignored --nocapture"]
    fn exposed_rocks() {
        use crate::rock::{Stone, Strata};
        use std::collections::BTreeMap;
        /// Shares of the Earth's land (%), by Blatt & Jones 1975. Within the sedimentary rock,
        /// about a quarter is carbonate, and shale and sandstone share the rest about equally
        /// (Amiotte Suchet et al. 2003).
        const EARTH: [(&str, f64); 4] =
            [("sedimentary", 66.0), ("metamorphic", 17.0), ("intrusive", 9.0), ("volcanic", 8.0)];
        /// Loose sediment thicker than this (m) counts as what shows, as on geological maps.
        const MAPPED: f32 = 3.0;

        let mut kinds = BTreeMap::<&str, u32>::new();
        let mut provinces = BTreeMap::<String, BTreeMap<String, u32>>::new();
        let mut heights = Vec::new();
        // (Independent worlds: side by side, as each leaves cores idle part of the time.)
        let worlds: Vec<_> = std::thread::scope(|s| {
            let simulate = |seed| {
                let params = GenParams { seed, shape: WorldShape::new(768, 512).unwrap() };
                (params, Planet::simulate(params).unwrap())
            };
            let runs: Vec<_> = (1..=4).map(|seed| s.spawn(move || simulate(seed))).collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        for (params, planet) in worlds {
            let strata = Strata::new(params);
            let (w, h) = planet.size();
            for (cx, cy) in (0..h).step_by(3).flat_map(|y| (0..w).step_by(3).map(move |x| (x, y))) {
                let c = planet.cell(cx, cy);
                if c.sea || c.has_lake() {
                    continue;
                }
                heights.push(c.elevation);
                let (x, y) = planet.cell_center(cx, cy);
                let stone = strata.exposed(planet.geology(), (x, y, (c.elevation - c.sediment) as f64 - 1.0));
                let kind = match stone {
                    _ if c.sediment > MAPPED => "sedimentary",
                    Stone::Sandstone | Stone::Conglomerate | Stone::Limestone | Stone::Shale => "sedimentary",
                    Stone::Granite | Stone::Gabbro => "intrusive",
                    Stone::Basalt | Stone::Andesite | Stone::Rhyolite | Stone::Tuff => "volcanic",
                    _ => "metamorphic",
                };
                *kinds.entry(kind).or_default() += 1;
                let name = if c.sediment > MAPPED { "Loose".to_owned() } else { format!("{stone:?}") };
                for province in [format!("{:?}", c.rock), "(all)".into()] {
                    *provinces.entry(province).or_default().entry(name.clone()).or_default() += 1;
                }
            }
        }
        let land = heights.len() as f64;
        for (kind, earth) in EARTH {
            println!("{kind:12} {:5.1} % (Earth {earth:.0} %)", 100.0 * kinds[kind] as f64 / land);
        }
        for (province, stones) in &provinces {
            let total: u32 = stones.values().sum();
            let mut stones: Vec<_> = stones.iter().map(|(s, n)| (100.0 * *n as f64 / total as f64, s)).collect();
            stones.sort_by(|a, b| b.0.total_cmp(&a.0));
            let list: Vec<String> =
                stones.iter().filter(|s| s.0 >= 1.5).map(|(share, s)| format!("{s} {share:.0}")).collect();
            println!("{province:12} {:5.1} %: {}", 100.0 * total as f64 / land, list.join(", "));
        }
        heights.sort_by(f32::total_cmp);
        println!("99.9 % of the land is below {:.0} m", heights[heights.len() * 999 / 1000]);
    }

    #[test]
    #[ignore = "timing; run with --release --ignored --nocapture"]
    fn chunk_generation_time() {
        let content = Content::load_default().unwrap();
        let params = GenParams { seed: 1, shape: WorldShape::new(512, 256).unwrap() };
        let g = Generator::new(params, Arc::new(Planet::simulate(params).unwrap()), &content.blocks).unwrap();
        let start = std::time::Instant::now();
        let mut n = 0;
        for x in 0..20 {
            for y in -10..10 {
                std::hint::black_box(g.generate(ChunkPos::new(x * 7, y * 5)));
                n += 1;
            }
        }
        println!("{:.2} ms per column", start.elapsed().as_secs_f64() * 1000.0 / n as f64);
    }
}
