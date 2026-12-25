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

/// Chunks of the golden world: the origin, both sides of the X seam, the south wall, open
/// sea, land with rivers, a river entering a lake, and hills of volcanic, metamorphic and
/// folded rock.
const CHUNKS: [(i32, i32); 19] = [
    (0, 0),
    (511, 0),
    (1, 1),
    (10, -128),
    (200, 0),
    (420, 0),
    (440, -60),
    (455, -101),
    (461, -91),
    (468, -91),
    (78, -13),
    (84, -11),
    (39, -103),
    (38, -103),
    (40, -103),
    (39, -102),
    (230, -27),
    (215, 68),
    (10, -75),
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
