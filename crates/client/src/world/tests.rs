use super::light::Channel;
use super::*;
use lambda_core::block::LIGHT_STEPS;
use lambda_core::{Content, LocalPos};

const GROUND: i32 = 0;

struct Fixture {
    world: ClientWorld,
    stone: BlockState,
    torch: BlockState,
}

fn fixture() -> Fixture {
    let content = Content::load_default().unwrap();
    let stone = content.blocks.default_state_of("granite");
    let torch = content.blocks.default_state_of("torch");
    let world = ClientWorld::new(WorldShape::new(8, 8).unwrap(), content.blocks.clone());
    Fixture { world, stone, torch }
}

/// A column of stone up to and including z = GROUND.
fn flat(pos: ChunkPos, stone: BlockState) -> Arc<ChunkColumn> {
    let mut c = ChunkColumn::empty(pos);
    for x in 0..32 {
        for y in 0..32 {
            for z in GROUND - 3..=GROUND {
                c.set_natural(LocalPos::new(x, y, z), stone);
            }
        }
    }
    Arc::new(c)
}

/// Sky light level at a position, in whole levels (rounded down).
fn sky(w: &ClientWorld, x: i32, y: i32, z: i32) -> u8 {
    Channel::Sky.get(w.light(BlockPos::new(x, y, z))) / LIGHT_STEPS
}

/// Block light level at a position, in whole levels (rounded down).
fn block_light(w: &ClientWorld, x: i32, y: i32, z: i32) -> u8 {
    Channel::Block.get(w.light(BlockPos::new(x, y, z))) / LIGHT_STEPS
}

#[test]
fn open_sky_and_ground() {
    let mut f = fixture();
    f.world.insert_column(flat(ChunkPos::new(0, 0), f.stone));
    assert_eq!(sky(&f.world, 5, 5, 200), 15);
    assert_eq!(sky(&f.world, 5, 5, GROUND + 1), 15);
    assert_eq!(sky(&f.world, 5, 5, GROUND), 0);
}

#[test]
fn light_spreads_under_overhang_and_across_columns() {
    let mut f = fixture();
    // Roof over x in 10..32 of column (0,0) at z = GROUND + 3, continuing into column (1,0).
    let mut a = (*flat(ChunkPos::new(0, 0), f.stone)).clone();
    for x in 10..32 {
        for y in 0..32 {
            a.set_natural(LocalPos::new(x, y, GROUND + 3), f.stone);
        }
    }
    let mut b = (*flat(ChunkPos::new(1, 0), f.stone)).clone();
    for x in 0..32 {
        for y in 0..32 {
            b.set_natural(LocalPos::new(x, y, GROUND + 3), f.stone);
        }
    }
    f.world.insert_column(Arc::new(b));
    f.world.insert_column(Arc::new(a));
    // Under the roof, light falls off by one per block from the opening at x = 9.
    assert_eq!(sky(&f.world, 9, 5, GROUND + 1), 15);
    assert_eq!(sky(&f.world, 10, 5, GROUND + 1), 14);
    assert_eq!(sky(&f.world, 20, 5, GROUND + 1), 4);
    // ...and it crossed into the neighbouring column (inserted first).
    assert_eq!(sky(&f.world, 31, 5, GROUND + 1), 0);
    assert_eq!(sky(&f.world, 23, 5, GROUND + 1), 1);
}

#[test]
fn torch_placement_and_removal() {
    let mut f = fixture();
    f.world.insert_column(flat(ChunkPos::new(0, 0), f.stone));
    let p = BlockPos::new(16, 16, GROUND + 1);
    f.world.set_block(p, f.torch);
    assert_eq!(block_light(&f.world, 16, 16, GROUND + 1), 14);
    assert_eq!(block_light(&f.world, 20, 16, GROUND + 1), 10);
    assert!(f.world.take_dirty().contains(&SectionPos { chunk: ChunkPos::new(0, 0), index: 8 }));
    f.world.set_block(p, BlockState::AIR);
    assert_eq!(block_light(&f.world, 16, 16, GROUND + 1), 0);
    assert_eq!(block_light(&f.world, 20, 16, GROUND + 1), 0);
}

#[test]
fn digging_a_shaft_lets_sky_in() {
    let mut f = fixture();
    f.world.insert_column(flat(ChunkPos::new(0, 0), f.stone));
    for z in GROUND - 3..=GROUND {
        f.world.set_block(BlockPos::new(4, 4, z), BlockState::AIR);
    }
    assert_eq!(sky(&f.world, 4, 4, GROUND - 3), 15);
    // Fill it back in: the shaft goes dark again.
    f.world.set_block(BlockPos::new(4, 4, GROUND), f.stone);
    assert_eq!(sky(&f.world, 4, 4, GROUND - 3), 0);
    assert_eq!(sky(&f.world, 4, 4, GROUND + 1), 15);
}

#[test]
fn wraps_around_the_seam() {
    let mut f = fixture();
    let last = f.world.shape().circumference_chunks() - 1;
    let mut roofed = (*flat(ChunkPos::new(last, 0), f.stone)).clone();
    for x in 0..32 {
        for y in 0..32 {
            roofed.set_natural(LocalPos::new(x, y, GROUND + 3), f.stone);
        }
    }
    f.world.insert_column(flat(ChunkPos::new(0, 0), f.stone));
    f.world.insert_column(Arc::new(roofed));
    let c = f.world.shape().circumference_blocks();
    assert_eq!(sky(&f.world, c - 1, 5, GROUND + 1), 14);
    assert_eq!(sky(&f.world, -2, 5, GROUND + 1), 13, "non-canonical access wraps");
}

/// Timing of column integration and padded snapshots on realistic terrain.
/// Run with `cargo test --release -p lambda_client -- --ignored --nocapture bench`.
#[test]
#[ignore]
fn bench_column_integration() {
    use lambda_worldgen::GenParams;
    let content = Content::load_default().unwrap();
    let shape = WorldShape::default();
    let generator = lambda_worldgen::create("dev", GenParams { seed: 5, shape }, &content).unwrap();
    let columns: Vec<_> = (0..64).map(|i| Arc::new(generator.generate(ChunkPos::new(i % 8, i / 8)))).collect();
    let mut world = ClientWorld::new(shape, content.blocks.clone());
    let start = std::time::Instant::now();
    for c in columns {
        world.insert_column(c);
    }
    let per_column = start.elapsed() / 64;
    let dirty: Vec<_> = world.take_dirty().into_iter().filter(|p| world.is_meshable(p.chunk)).collect();
    let start = std::time::Instant::now();
    for &p in &dirty {
        std::hint::black_box(world.padded_section(p));
    }
    let per_snapshot = start.elapsed() / dirty.len().max(1) as u32;
    let models = crate::render::models::BlockModels::new(&content.blocks, &crate::render::textures::TextureSet::load());
    let start = std::time::Instant::now();
    for &p in &dirty {
        std::hint::black_box(crate::render::mesh::build(&world.padded_section(p), &models));
    }
    let per_mesh = start.elapsed() / dirty.len().max(1) as u32 - per_snapshot;
    println!(
        "insert+light: {per_column:?}/column; snapshot: {per_snapshot:?}/section; mesh: {per_mesh:?}/section ({} sections)",
        dirty.len()
    );
}

/// With the server sending a disc of `view radius + LOAD_MARGIN` chunks (by chunk-centre
/// distance), everything within the view distance of the camera must be meshable, wherever the
/// camera is inside its chunk.
#[test]
fn load_margin_covers_view_distance() {
    use lambda_core::coords::{CHUNK_SHIFT, CHUNK_SIZE};
    let content = Content::load_default().unwrap();
    let shape = WorldShape::new(64, 64).unwrap();
    for view_radius in [1, 2, 5] {
        let load_radius = view_radius + LOAD_MARGIN;
        let mut world = ClientWorld::new(shape, content.blocks.clone());
        for dy in -load_radius..=load_radius {
            for dx in -load_radius..=load_radius {
                if dx * dx + dy * dy <= load_radius * load_radius {
                    let p = shape.canonical_chunk(ChunkPos::new(dx, dy));
                    world.insert_column(Arc::new(ChunkColumn::empty(p)));
                }
            }
        }
        let view_distance = (view_radius * CHUNK_SIZE) as f64;
        for (cx, cy) in [(0.5, 0.5), (16.0, 16.0), (31.5, 31.5), (0.5, 31.5)] {
            for step in 0..64 {
                let angle = step as f64 / 64.0 * std::f64::consts::TAU;
                let (x, y) = (cx + angle.cos() * view_distance, cy + angle.sin() * view_distance);
                let chunk = shape.canonical_chunk(ChunkPos::new(
                    (x.floor() as i32) >> CHUNK_SHIFT,
                    (y.floor() as i32) >> CHUNK_SHIFT,
                ));
                assert!(
                    world.is_meshable(chunk),
                    "view radius {view_radius}: camera at ({cx}, {cy}), point ({x:.1}, {y:.1}) in unmeshable {chunk}"
                );
            }
        }
    }
}

/// Below a block that absorbs light, sky light loses 1 + absorption per block on the way down,
/// both when a column is first lit and after an edit.
#[test]
fn sky_light_below_an_absorbing_roof() {
    let mut f = fixture();
    let content = Content::load_default().unwrap();
    let leaves = content.blocks.default_state_of("oak_leaves");
    let roof = GROUND + 10;
    let mut c = (*flat(ChunkPos::new(0, 0), f.stone)).clone();
    for x in 0..32 {
        for y in 0..32 {
            c.set_natural(LocalPos::new(x, y, roof), leaves);
        }
    }
    f.world.insert_column(Arc::new(c));
    let column = |w: &ClientWorld| (GROUND + 1..=roof).map(|z| sky(w, 16, 16, z)).collect::<Vec<_>>();
    let initial = column(&f.world);
    assert_eq!(sky(&f.world, 16, 16, roof), 13);
    assert_eq!(sky(&f.world, 16, 16, roof - 1), 12);
    assert_eq!(sky(&f.world, 16, 16, roof - 2), 11);

    f.world.set_block(BlockPos::new(16, 16, roof), BlockState::AIR);
    assert_eq!(sky(&f.world, 16, 16, GROUND + 1), 15, "full sky light straight down through the gap");
    f.world.set_block(BlockPos::new(16, 16, roof), leaves);
    assert_eq!(column(&f.world), initial);
}

/// Daylight sinks into water losing only the water's absorption per block; elsewhere light
/// loses a level per block plus absorption, including torchlight through water. Light reaches
/// pockets beside the lakebed, and edits restore the initial light.
#[test]
fn light_in_water() {
    let mut f = fixture();
    let content = Content::load_default().unwrap();
    let water = content.blocks.default_state_of("water");
    let absorption = content.blocks.light_absorption(water);
    let surface = GROUND + 10;
    let mut c = (*flat(ChunkPos::new(0, 0), f.stone)).clone();
    for x in 0..32 {
        for y in 0..32 {
            for z in GROUND + 1..=surface {
                c.set_natural(LocalPos::new(x, y, z), water);
            }
        }
    }
    // A pocket in the lakebed, open above at (16, 16) and reaching sideways under (17, 16).
    for (x, z) in [(16, GROUND), (16, GROUND - 1), (17, GROUND - 1)] {
        c.set_natural(LocalPos::new(x, 16, z), BlockState::AIR);
    }
    f.world.insert_column(Arc::new(c));
    let steps = |w: &ClientWorld, x, z, ch: Channel| ch.get(w.light(BlockPos::new(x, 16, z)));

    let at_depth = |d: i32| MAX_LIGHT - absorption * d as u8;
    assert!(absorption > 0 && absorption < LIGHT_STEPS);
    assert_eq!(steps(&f.world, 5, surface, Channel::Sky), at_depth(1));
    assert_eq!(steps(&f.world, 5, GROUND + 1, Channel::Sky), at_depth(10));
    // Out of the water into the pocket: a level per block again.
    let bottom = at_depth(10);
    assert_eq!(steps(&f.world, 16, GROUND, Channel::Sky), bottom - LIGHT_STEPS);
    assert_eq!(steps(&f.world, 17, GROUND - 1, Channel::Sky), bottom - 3 * LIGHT_STEPS, "lit sideways");

    let initial: Vec<_> = (GROUND - 1..=surface).map(|z| steps(&f.world, 16, z, Channel::Sky)).collect();
    f.world.set_block(BlockPos::new(16, 16, surface), f.stone);
    f.world.set_block(BlockPos::new(16, 16, surface), water);
    let after: Vec<_> = (GROUND - 1..=surface).map(|z| steps(&f.world, 16, z, Channel::Sky)).collect();
    assert_eq!(after, initial);

    // A torch on the lakebed: its light fades by a level plus the absorption per block of water.
    f.world.set_block(BlockPos::new(5, 16, GROUND + 1), f.torch);
    let torch = content.blocks.light_emission(f.torch) * LIGHT_STEPS;
    assert_eq!(steps(&f.world, 5, GROUND + 3, Channel::Block), torch - 2 * (LIGHT_STEPS + absorption));
}
