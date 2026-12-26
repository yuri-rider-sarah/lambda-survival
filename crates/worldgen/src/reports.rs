//! Measurements of generated worlds, to tune generation against (design doc §7, Scale). Run each
//! with `cargo test --release -p lambda_worldgen <name> -- --ignored --nocapture` (`reports:: --skip time` for
//! all but the timing, which must run alone).

use crate::model::{Model, Water};
use crate::planet::Planet;
use crate::planet::Soil;
use crate::{DEPOSITS, GenParams, Generator, WorldGenerator};
use lambda_world::ChunkPos;
use lambda_world::{Content, WorldShape};
use std::sync::{Arc, OnceLock};

/// What `measure` finds in each of a few worlds, side by side. (Reports run together share the
/// worlds' simulation, which takes most of their time.)
fn in_worlds<T: Send>(measure: impl Fn(GenParams, Arc<Planet>) -> T + Sync) -> Vec<T> {
    static WORLDS: [OnceLock<Arc<Planet>>; 4] = [const { OnceLock::new() }; 4];
    std::thread::scope(|s| {
        let measure = &measure;
        let run = |seed: u64, world: &'static OnceLock<Arc<Planet>>| {
            let params = GenParams { seed, shape: WorldShape::new(768, 512).unwrap() };
            let planet = world.get_or_init(|| Arc::new(Planet::simulate(params).unwrap()));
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
                Stone::Granite | Stone::Gabbro => "intrusive",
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
        for (x, y) in (2..h - 2).step_by(STEP).flat_map(|y| (0..w).step_by(STEP).map(move |x| (x, y - h / 2))) {
            looked += 1;
            let exposed = generator.exposed(ChunkPos::new(x, y));
            if exposed.land {
                land += 1;
                for (k, n) in shown.iter_mut().enumerate() {
                    *n += exposed.blocks.iter().any(|e| e.deposit as usize == k) as u32;
                }
            }
        }
        let time = start.elapsed().as_secs_f64() * 1000.0 / looked as f64;
        println!("world {}: {land} land chunks, {time:.2} ms each: {shown:?}", params.seed);
        (land, shown)
    });
    let land: u32 = worlds.iter().map(|w| w.0).sum();
    for (k, name) in DEPOSITS.iter().enumerate() {
        let share = worlds.iter().map(|w| w.1[k]).sum::<u32>() as f64 / land as f64;
        println!("{name:18} {:5.2} % of land chunks, some {:5.0} blocks apart", 100.0 * share, 32.0 / share.sqrt());
    }
}
