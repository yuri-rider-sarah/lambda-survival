//! Golden tests: they make it hard to change the generator's output without bumping its
//! version numbers (design doc §7).
//!
//! `golden.ron` lists, for each generator version, a hash of the terrain pass alone and of
//! complete columns, for a fixed seed, world and set of chunks. The latest entry must be for
//! [`GENERATOR_VERSION`] and match the current output, and [`OLDEST_COMPATIBLE`] must be the
//! latest version whose terrain differs from the version before, unless that entry declares
//! the change upgradable (`upgradable: true`).

use crate::planet::Planet;
use crate::rng::fnv1a;
use crate::{GENERATOR_VERSION, GenParams, Generator, OLDEST_COMPATIBLE, WorldGenerator};
use lambda_world::LocalPos;
use lambda_world::coords::{CHUNK_SIZE, SECTION_VOLUME};
use lambda_world::{ChunkColumn, ChunkPos, Content, WorldShape};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Deserialize, Debug)]
struct Entry {
    version: u32,
    terrain: u64,
    full: u64,
    /// Whether worlds of the version before upgrade to this one, though its terrain changed.
    #[serde(default)]
    upgradable: bool,
}

const SEED: u64 = 2;

/// Chunks of the golden world: the origin, both sides of the X seam, the south wall, open sea,
/// rivers, a river entering a lake, gravel with gold, tin and flint, bog iron, laterite, and shield,
/// granite, sedimentary, metamorphic and volcanic rock. ([`candidates`] finds others.)
const CHUNKS: [(i32, i32); 20] = [
    (0, 0),
    (511, 0),
    (1, 1),
    (10, -128),
    (200, 0),
    (420, 0),
    (82, -124),
    (84, -124),
    (506, -124),
    (506, -123),
    (99, -28),
    (486, 75),
    (80, -124),
    (22, -122),
    (230, -41),
    (497, -30),
    (24, -34),
    (10, -86),
    (28, -46),
    (231, -83),
];

/// Hashes columns by block names (runtime ids change when content is added).
fn hash_columns(columns: &[ChunkColumn], content: &Content) -> u64 {
    let mut names: HashMap<_, u64> = HashMap::new();
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for col in columns {
        for section in col.sections() {
            for i in 0..SECTION_VOLUME {
                let s = section.get(i);
                let name = *names.entry(s).or_insert_with(|| fnv1a(&content.blocks.state_name(s)));
                h = (h ^ name).wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
    }
    h
}

#[test]
fn output_matches_the_versions() {
    let content = Content::load_default().unwrap();
    let params = GenParams { seed: SEED, shape: WorldShape::new(512, 256).unwrap() };
    let generator = Generator::new(params, Arc::new(Planet::simulate(params).unwrap()), &content.blocks).unwrap();
    let chunks = CHUNKS.map(|(x, y)| ChunkPos::new(x, y));
    let terrain_columns = chunks.map(|p| generator.terrain(p));
    // The chunks must cover rivers (water above the sea's level).
    let water = content.blocks.type_by_name("water").map(|t| content.blocks.block_type(t).default_state());
    let river = terrain_columns.iter().any(|c| {
        (0..CHUNK_SIZE as u8)
            .any(|x| (0..CHUNK_SIZE as u8).any(|y| (1..400).any(|z| Some(c.get(LocalPos::new(x, y, z))) == water)))
    });
    assert!(river, "no golden chunk has a river: pick others");
    let terrain = hash_columns(&terrain_columns, &content);
    let full = hash_columns(&chunks.map(|p| generator.generate(p)), &content);
    let current = format!("(version: {GENERATOR_VERSION}, terrain: {terrain:#018x}, full: {full:#018x}),");

    let entries: Vec<Entry> = ron::from_str(include_str!("../golden.ron")).unwrap();
    for pair in entries.windows(2) {
        assert!(pair[0].version < pair[1].version, "golden.ron: versions must increase");
    }
    let Some(last) = entries.last().filter(|e| e.version == GENERATOR_VERSION) else {
        panic!("golden.ron has no entry for GENERATOR_VERSION {GENERATOR_VERSION}: append\n    {current}");
    };
    assert!(
        (last.terrain, last.full) == (terrain, full),
        "the generator's output changed: bump GENERATOR_VERSION (and set OLDEST_COMPATIBLE if the \
         terrain hash changed), then append to golden.ron\n    {current}\n(golden.ron has {last:?})"
    );
    let terrain_changed = entries
        .windows(2)
        .rev()
        .find(|pair| pair[0].terrain != pair[1].terrain && !pair[1].upgradable)
        .map_or(entries[0].version, |pair| pair[1].version);
    assert_eq!(
        OLDEST_COMPATIBLE, terrain_changed,
        "OLDEST_COMPATIBLE must be the version whose terrain last changed (but for changes declared upgradable)"
    );
}

/// Lists chunks of the golden world with things worth covering, for [`CHUNKS`] when a change to
/// the planet moved them.
#[test]
#[ignore = "a tool; run with --release --ignored --nocapture"]
fn candidates() {
    let content = Content::load_default().unwrap();
    let params = GenParams { seed: SEED, shape: WorldShape::new(512, 256).unwrap() };
    let planet = Arc::new(Planet::simulate(params).unwrap());
    let generator = Generator::new(params, planet.clone(), &content.blocks).unwrap();
    let (w, h) = planet.size();
    let mut found: std::collections::BTreeMap<String, Vec<(i32, i32)>> = Default::default();
    for i in 0..w * h {
        let (cx, cy) = (i % w, i / w);
        let cell = planet.cell(cx, cy);
        // Of what is common, a few (a prime step, so the places aren't all alike).
        if cell.sea || !(cell.has_river() || cell.salt || i % 37 == 0) {
            continue;
        }
        let (x, y) = planet.cell_center(cx, cy);
        let (x, y) = (x as i32 + cell.course[0] as i32, y as i32 + cell.course[1] as i32);
        let surface = generator.surface(x, y);
        let into_lake = cell.has_river()
            && cell.flow.is_some_and(|(dx, dy)| {
                let (nx, ny) = ((cx as i32 + dx).rem_euclid(w as i32) as usize, cy as i32 + dy);
                (0..h as i32).contains(&ny) && planet.cell(nx, ny as usize).has_lake()
            });
        let kinds = [
            (surface.body == crate::Water::River && surface.water > 0).then(|| "river".to_owned()),
            into_lake.then(|| "river into a lake".to_owned()),
            cell.salt.then(|| "salt lake".to_owned()),
            Some(format!("top {}", content.blocks.state_name(surface.block))),
            Some(format!("rock {:?}", cell.rock)),
            Some(format!("soil {:?}", cell.soil)),
        ];
        for kind in kinds.into_iter().flatten() {
            let places = found.entry(kind).or_default();
            let chunk = (x.div_euclid(CHUNK_SIZE), y.div_euclid(CHUNK_SIZE));
            if places.len() < 6 && !places.contains(&chunk) {
                places.push(chunk);
            }
        }
    }
    for (kind, places) in found {
        println!("{kind}: {places:?}");
    }
}
