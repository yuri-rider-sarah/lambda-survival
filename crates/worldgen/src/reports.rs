//! Measurements of generated worlds, to tune generation against (design doc §7, Scale). Run each
//! with `cargo test --release -p lambda_worldgen <name> -- --ignored --nocapture` (`reports:: --skip time` for
//! all but the timing, which must run alone).

mod walks;

use self::walks::Walks;
use crate::model::{Model, Water};
use crate::planet::Planet;
use crate::planet::Soil;
use crate::{DEPOSITS, GenParams, Generator, WorldGenerator};
use lambda_world::ChunkPos;
use lambda_world::{Content, WorldShape};
use std::sync::{Arc, OnceLock};

/// The planet of a world. With `PLANETS` set to a directory, it is kept there and reused, to tune chunk
/// generation quickly: empty it whenever the simulation changes.
fn planet(params: GenParams) -> Planet {
    let Some(dir) = std::env::var_os("PLANETS") else { return Planet::simulate(params).unwrap() };
    let path = std::path::Path::new(&dir).join(format!("{}.planet", params.seed));
    if let Ok(bytes) = std::fs::read(&path) {
        return Planet::decode(&bytes, params.shape).unwrap();
    }
    let planet = Planet::simulate(params).unwrap();
    std::fs::write(path, planet.encode()).unwrap();
    planet
}

/// What `measure` finds in each of a few worlds, side by side. (Reports run together share the
/// worlds' simulation, which takes most of their time.)
fn in_worlds<T: Send>(measure: impl Fn(GenParams, Arc<Planet>) -> T + Sync) -> Vec<T> {
    static WORLDS: [OnceLock<Arc<Planet>>; 4] = [const { OnceLock::new() }; 4];
    std::thread::scope(|s| {
        let measure = &measure;
        let run = |seed: u64, world: &'static OnceLock<Arc<Planet>>| {
            let params = GenParams { seed, shape: WorldShape::new(768, 512).unwrap() };
            let planet = world.get_or_init(|| Arc::new(planet(params)));
            measure(params, planet.clone())
        };
        let runs: Vec<_> = (1..).zip(&WORLDS).map(|(seed, world)| s.spawn(move || run(seed, world))).collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    })
}

/// How common deposits are on dry land, over a few worlds, beside the Earth's shares; and
/// where some are, to look at.
#[test]
#[ignore = "a report; run with --release --ignored --nocapture"]
fn deposits() {
    use crate::model::{Deposit, Lens};
    use crate::rock::{Stone, Strata};
    use std::collections::BTreeMap;
    /// How deep under the ground to look, in blocks: as deep as the sediments reach nearly
    /// everywhere, and as deep as a mine easily goes.
    const DEPTHS: [i32; 2] = [400, 60];
    /// Shares of the Earth's land (%) that have them underneath, or on them. Coal: of the
    /// USA (Averitt 1975, USGS Professional Paper 820); evaporites: Ford & Williams 1989;
    /// peat: Xu et al. 2018 (PEATMAP).
    const EARTH: [(&str, f64); 3] = [("coal", 13.0), ("evaporites", 25.0), ("peat", 2.8)];
    const STONES: [Stone; 8] = [
        Stone::Coal,
        Stone::RockSalt,
        Stone::Gypsum,
        Stone::FlintyLimestone,
        Stone::BandedIron,
        Stone::Greenstone,
        Stone::Obsidian,
        Stone::Ironstone,
    ];
    let worlds = in_worlds(|params, planet| {
        let mut land = 0;
        let strata = Strata::new(params);
        let model = Model::new(params, planet.clone());
        let mut places = BTreeMap::<String, (u32, Vec<(i32, i32, i32)>)>::new();
        let mut note = |name: String, at: (i32, i32, i32)| {
            let (n, some) = places.entry(name).or_default();
            *n += 1;
            if some.len() < 3 {
                some.push(at);
            }
        };
        let (w, h) = planet.size();
        for (cx, cy) in (4..h - 4).step_by(9).flat_map(|y| (0..w).step_by(9).map(move |x| (x, y))) {
            let cell = planet.cell(cx, cy);
            if cell.sea {
                continue;
            }
            let (x, y) = planet.cell_center(cx, cy);
            let c = model.column(x as i32, y as i32);
            let at = (x as i32, y as i32, c.ground);
            if cell.has_lake() {
                if cell.salt {
                    note("under a salt lake".into(), at);
                }
                continue;
            }
            land += 1;
            if cell.soil == Soil::Peat {
                note("peat".into(), at);
            }
            if cell.soil == Soil::Laterite {
                note("laterite".into(), at);
            }
            if let Some(lens) = c.lens {
                note(format!("{:?}", lens.deposit), at);
            }
            let core = strata.core(planet.geology(), (x, y), c.ground - c.sediment);
            let mut depth_of = STONES.map(|_| i32::MAX);
            for (depth, stone) in (0..DEPTHS[0]).zip(core) {
                if let Some(k) = STONES.iter().position(|&s| s == stone) {
                    depth_of[k] = depth_of[k].min(depth);
                }
            }
            for (stone, depth) in STONES.iter().zip(depth_of) {
                if depth == 0 {
                    note(format!("{stone:?} at the surface"), at);
                }
                for limit in DEPTHS.into_iter().filter(|&limit| depth < limit) {
                    note(format!("{stone:?} within {limit}"), at);
                }
            }
            if depth_of[1].min(depth_of[2]) < DEPTHS[0] {
                note(format!("evaporites within {}", DEPTHS[0]), at);
            }
        }
        // Rivers' beds, and how rich they are.
        let mut richness = [Vec::new(), Vec::new()];
        for (cx, cy) in (4..h - 4).flat_map(|y| (0..w).step_by(3).map(move |x| (x, y))) {
            let cell = planet.cell(cx, cy);
            if cell.sea || cell.has_lake() || !cell.has_river() {
                continue;
            }
            richness[0].push(cell.gold);
            richness[1].push(cell.tin);
            let (x, y) = planet.cell_center(cx, cy);
            let (x, y) = (x as i32 + cell.course[0] as i32, y as i32 + cell.course[1] as i32);
            let c = model.column(x, y);
            if c.body == Water::River {
                note("river".into(), (x, y, c.ground));
                if let Some(Lens { deposit: deposit @ (Deposit::Gold | Deposit::Tin), .. }) = c.lens {
                    note(format!("river with {deposit:?}"), (x, y, c.ground));
                }
            }
        }
        for (name, mut v) in ["gold", "tin"].into_iter().zip(richness) {
            v.sort_by(f32::total_cmp);
            let quantiles = [50, 75, 90, 97].map(|q| v[(v.len() - 1) * q / 100]);
            println!("world {}: {name} in rivers, 50/75/90/97 %: {quantiles:.2?}", params.seed);
        }
        (params.seed, land, places)
    });
    let land: u32 = worlds.iter().map(|w| w.1).sum();
    let mut found = BTreeMap::<String, u32>::new();
    for (seed, _, places) in worlds {
        println!("world {seed}:");
        for (name, (n, some)) in places {
            println!("    {n:6} {name}: {some:?}");
            *found.entry(name).or_default() += n;
        }
    }
    for (name, earth) in EARTH {
        println!("{name}: Earth {earth} %");
    }
    for (name, n) in found {
        println!("{name:32} {:6.2} %", 100.0 * n as f64 / land as f64);
    }
}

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

    let worlds = in_worlds(|params, planet| {
        // The kind of rock, the rock, its province, and the ground's height, at each place.
        let mut places = Vec::<(&str, String, String, f32)>::new();
        let strata = Strata::new(params);
        let (w, h) = planet.size();
        for (cx, cy) in (0..h).step_by(3).flat_map(|y| (0..w).step_by(3).map(move |x| (x, y))) {
            let c = planet.cell(cx, cy);
            if c.sea || c.has_lake() {
                continue;
            }
            let (x, y) = planet.cell_center(cx, cy);
            let stone = strata.exposed(planet.geology(), (x, y, (c.elevation - c.sediment) as f64 - 1.0));
            let kind = match stone {
                _ if c.sediment > MAPPED => "sedimentary",
                Stone::Sandstone | Stone::Conglomerate | Stone::Limestone | Stone::Shale => "sedimentary",
                Stone::Coal
                | Stone::Fireclay
                | Stone::Ironstone
                | Stone::RockSalt
                | Stone::Gypsum
                | Stone::FlintyLimestone => "sedimentary",
                Stone::Granite | Stone::Granodiorite | Stone::Diorite | Stone::Pegmatite | Stone::Gabbro => "intrusive",
                Stone::Basalt | Stone::Andesite | Stone::Rhyolite | Stone::Obsidian | Stone::Tuff => "volcanic",
                _ => "metamorphic",
            };
            let name = if c.sediment > MAPPED { "Loose".to_owned() } else { format!("{stone:?}") };
            places.push((kind, name, format!("{:?}", c.rock), c.elevation));
        }
        places
    });
    let mut kinds = BTreeMap::<&str, u32>::new();
    let mut provinces = BTreeMap::<String, BTreeMap<String, u32>>::new();
    let mut heights = Vec::new();
    for (kind, name, province, height) in worlds.into_iter().flatten() {
        *kinds.entry(kind).or_default() += 1;
        for province in [province, "(all)".into()] {
            *provinces.entry(province).or_default().entry(name.clone()).or_default() += 1;
        }
        heights.push(height);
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
    let params = GenParams { seed: 1, shape: WorldShape::new(768, 512).unwrap() };
    let g = Generator::new(params, Arc::new(planet(params)), &content.blocks).unwrap();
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

/// How easily a player walking about finds each deposit: the share of land chunks that show some
/// in the open, and how far apart such chunks are, roughly. (The map viewer's `exposed` layer
/// shows where.)
#[test]
#[ignore = "a report; run with --release --ignored --nocapture"]
fn visible_deposits() {
    /// Every how many-th chunk to look at, along X and Y.
    const STEP: usize = 7;
    let content = Content::load_default().unwrap();
    let worlds = in_worlds(|params, planet| {
        let generator = Generator::new(params, planet, &content.blocks).unwrap();
        let start = std::time::Instant::now();
        let (w, h) = (params.shape.circumference_chunks(), params.shape.y_span_chunks());
        let (mut land, mut looked) = (0, 0);
        let mut shown = [0u32; DEPOSITS.len()];
        let mut entrances = 0u32;
        for (x, y) in (2..h - 2).step_by(STEP).flat_map(|y| (0..w).step_by(STEP).map(move |x| (x, y - h / 2))) {
            looked += 1;
            let exposed = generator.exposed(ChunkPos::new(x, y));
            if exposed.land {
                land += 1;
                entrances += !exposed.entrances.is_empty() as u32;
                for (k, n) in shown.iter_mut().enumerate() {
                    *n += exposed.blocks.iter().any(|e| e.deposit as usize == k) as u32;
                }
            }
        }
        let time = start.elapsed().as_secs_f64() * 1000.0 / looked as f64;
        println!("world {}: {land} land chunks, {time:.2} ms each: {shown:?}", params.seed);
        (land, shown, entrances)
    });
    let land: u32 = worlds.iter().map(|w| w.0).sum();
    let entrances = worlds.iter().map(|w| w.2).sum::<u32>();
    let shown = DEPOSITS.iter().enumerate().map(|(k, name)| (*name, worlds.iter().map(|w| w.1[k]).sum::<u32>()));
    for (name, n) in shown.chain([("cave entrances", entrances)]) {
        let share = n as f64 / land as f64;
        println!("{name:18} {:5.2} % of land chunks, some {:5.0} blocks apart", 100.0 * share, 32.0 / share.sqrt());
    }
}

/// Caves and veins, in blocks of chunks around places on land: how much of the caves can be reached
/// from the surface, how far apart entrances are, and what ore there is.
#[test]
#[ignore = "a report; run with --release --ignored --nocapture"]
fn caves() {
    use crate::rock::MINERALS;
    use lambda_world::coords::CHUNK_SIZE;
    use lambda_world::{BlockState, LocalPos};
    /// Heights to look at.
    const BOTTOM: i32 = -320;
    const TOP: i32 = 450;
    /// Chunks along the side of an area, and areas in each world.
    const SIDE: i32 = 16;
    const AREAS: usize = 2;
    let content = Content::load_default().unwrap();
    let blocks = &content.blocks;
    let worlds = in_worlds(|params, planet| {
        let generator = Generator::new(params, planet.clone(), blocks).unwrap();
        let (w, h) = planet.size();
        let cells = (0..).map(|k: usize| (k * 7919 % w, 40 + k * 104_729 % (h - 80)));
        let land = cells.filter(|&(x, y)| {
            let c = planet.cell(x, y);
            !c.sea && !c.has_lake() && c.elevation > 10.0
        });
        let (mut lines, mut walked) = (Vec::new(), Vec::new());
        for (cx, cy) in land.take(AREAS) {
            let (x, y) = planet.cell_center(cx, cy);
            let first = ChunkPos::new((x as i32).div_euclid(CHUNK_SIZE), (y as i32).div_euclid(CHUNK_SIZE));
            let columns: Vec<_> = (0..SIDE * SIDE)
                .map(|k| params.shape.canonical_chunk(ChunkPos::new(first.x + k % SIDE, first.y + k / SIDE)))
                .map(|pos| generator.terrain(pos))
                .collect();
            let size = SIDE * CHUNK_SIZE;
            let get = |x: i32, y: i32, z: i32| {
                let chunk = &columns[(y / CHUNK_SIZE * SIDE + x / CHUNK_SIZE) as usize];
                chunk.get(LocalPos::new((x % CHUNK_SIZE) as u8, (y % CHUNK_SIZE) as u8, z))
            };
            let height = TOP - BOTTOM;
            let index = |x: i32, y: i32, z: i32| ((y * size + x) * height + z - BOTTOM) as usize;
            // 0: not a cave; 1: cave; 2: cave under open sky.
            let mut state = vec![0u8; (size * size * height) as usize];
            let mut entrances = Vec::new();
            let mut ore = [0u32; MINERALS.len()];
            let (mut open, mut deep) = (0u32, 0u32);
            let (x0, y0) = (first.x * CHUNK_SIZE, first.y * CHUNK_SIZE);
            let surfaces = generator.surfaces(x0, y0, x0 + size, y0 + size);
            for (x, y) in (0..size).flat_map(|y| (0..size).map(move |x| (x, y))) {
                let surface = surfaces.get(x0 + x, y0 + y);
                let mut sky = true;
                for z in (BOTTOM..surface.ground.min(TOP)).rev() {
                    let b = get(x, y, z);
                    if b == BlockState::AIR {
                        state[index(x, y, z)] = 1 + sky as u8;
                        if sky && z == surface.ground - 1 {
                            entrances.push((x, y, z));
                        }
                        open += 1;
                        deep += (z < 0) as u32;
                    } else {
                        sky = false;
                        let name = blocks.def_of(b).id.as_str();
                        ore.iter_mut()
                            .zip(&MINERALS)
                            .for_each(|(n, v)| *n += (name == v.ore || name == v.weathered) as u32);
                    }
                }
            }
            walked.push(Walks::new(&state, size, height, |x, y, z| {
                MINERALS
                    .iter()
                    .any(|v| [v.ore, v.weathered].contains(&blocks.def_of(get(x, y, z + BOTTOM)).id.as_str()))
            }));
            // The connected pieces: their size, and whether one has an entrance.
            let mut pieces: Vec<(u32, bool)> = Vec::new();
            let mut stack = Vec::new();
            for start in 0..state.len() {
                if state[start] == 0 {
                    continue;
                }
                let mut piece = (0, false);
                stack.push(start as i32);
                while let Some(at) = stack.pop() {
                    let was = std::mem::take(&mut state[at as usize]);
                    if was == 0 {
                        continue;
                    }
                    piece.0 += 1;
                    piece.1 |= was == 2;
                    let (x, y, z) = (at / height % size, at / height / size, at % height);
                    let near = [
                        (x > 0, -height),
                        (x < size - 1, height),
                        (y > 0, -height * size),
                        (y < size - 1, height * size),
                        (z > 0, -1),
                        (z < height - 1, 1),
                    ];
                    stack.extend(near.iter().filter(|n| n.0 && state[(at + n.1) as usize] != 0).map(|n| at + n.1));
                }
                pieces.push(piece);
            }
            let reached: u32 = pieces.iter().filter(|p| p.1).map(|p| p.0).sum();
            let largest = pieces.iter().map(|p| p.0).max().unwrap_or(0);
            // Entrances nearer than this to one another count as one.
            let mut apart: Vec<(i32, i32)> = Vec::new();
            for &(x, y, _) in &entrances {
                if apart.iter().all(|&(a, b)| (a - x).abs().max((b - y).abs()) > 40) {
                    apart.push((x, y));
                }
            }
            lines.push((
                open,
                deep,
                reached,
                largest,
                apart.len(),
                ore,
                (x as i32, y as i32, planet.cell(cx, cy).rock),
            ));
        }
        (params.seed, lines, walked)
    });
    let mut walks = Walks::default();
    let mut total = (0u64, 0u64, 0u64, 0usize, [0u32; MINERALS.len()], 0u64);
    let mut areas = 0;
    for (seed, lines, walked) in worlds {
        walked.into_iter().for_each(|w| walks.add(w));
        for (open, deep, reached, largest, entrances, ore, at) in lines {
            println!(
                "world {seed} {at:?}: {open} open, {deep} below the sea, {reached} reached, largest piece {largest}, {entrances} entrances, ore {ore:?}"
            );
            total.0 += open as u64;
            total.1 += deep as u64;
            total.2 += reached as u64;
            total.3 += entrances;
            total.5 += largest as u64;
            total.4.iter_mut().zip(ore).for_each(|(t, n)| *t += n);
            areas += 1;
        }
    }
    let chunks = (areas * SIDE * SIDE) as f64;
    let share = |n: u64| 100.0 * n as f64 / total.0.max(1) as f64;
    println!(
        "{:.0} blocks open per chunk; {:.0} % below the sea's level; {:.0} % reached from the surface",
        total.0 as f64 / chunks,
        share(total.1),
        share(total.2)
    );
    println!("{:.0} % in the largest piece of each area", share(total.5));
    println!("an entrance per {:.0} blocks square", 32.0 * (chunks / total.3.max(1) as f64).sqrt());
    for (v, n) in MINERALS.iter().zip(total.4) {
        println!("{:12} {:6.1} blocks per chunk", v.ore, n as f64 / chunks);
    }
    walks.print();
}

/// What rock caves run through, by depth under the ground: the lower ones shouldn't all be alike.
#[test]
#[ignore = "a report; run with --release --ignored --nocapture"]
fn cave_rocks() {
    use crate::rock::Strata;
    use std::collections::BTreeMap;
    /// Depths to tell apart, in blocks.
    const DEPTHS: [i32; 5] = [0, 50, 100, 200, 300];
    /// Every how many-th chunk to look at, along X and Y.
    const STEP: usize = 24;
    let content = Content::load_default().unwrap();
    let worlds = in_worlds(|params, planet| {
        let generator = Generator::new(params, planet.clone(), &content.blocks).unwrap();
        let strata = Strata::new(params);
        let mut found = vec![BTreeMap::<String, u32>::new(); DEPTHS.len()];
        let (w, h) = (params.shape.circumference_chunks(), params.shape.y_span_chunks());
        for (x, y) in (2..h - 2).step_by(STEP).flat_map(|y| (0..w).step_by(STEP).map(move |x| (x, y - h / 2))) {
            for cave in generator.caves(ChunkPos::new(x, y)).iter().filter(|c| (c.x + c.y) % 3 == 0) {
                let depth = cave.ground - cave.floor;
                let at = (cave.x as f64 + 0.5, cave.y as f64 + 0.5, cave.floor as f64 - 0.5);
                let k = DEPTHS.iter().rposition(|&d| depth >= d).unwrap_or(0);
                *found[k].entry(format!("{:?}", strata.exposed(planet.geology(), at))).or_default() += 1;
            }
        }
        found
    });
    for (k, depth) in DEPTHS.iter().enumerate() {
        let mut stones = BTreeMap::<&str, u32>::new();
        for (name, n) in worlds.iter().flat_map(|w| &w[k]) {
            *stones.entry(name).or_default() += n;
        }
        let total: u32 = stones.values().sum();
        let mut stones: Vec<_> = stones.into_iter().map(|(s, n)| (100.0 * n as f64 / total as f64, s)).collect();
        stones.sort_by(|a, b| b.0.total_cmp(&a.0));
        let list: Vec<String> = stones.iter().filter(|s| s.0 >= 1.0).map(|(p, s)| format!("{s} {p:.0}")).collect();
        println!("from {depth} blocks down ({total}): {}", list.join(", "));
    }
}
