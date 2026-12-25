use super::light::Channel;
use super::*;
use lambda_world::block::LIGHT_STEPS;
use lambda_world::{ChunkColumn, Content, LocalPos};

const GROUND: i32 = 0;

struct Fixture {
    world: World,
    stone: BlockState,
    torch: BlockState,
}

fn fixture() -> Fixture {
    let content = Content::load_default().unwrap();
    let stone = content.blocks.default_state_of("granite");
    let torch = content.blocks.default_state_of("torch");
    let world = World::new(WorldShape::new(8, 8).unwrap(), content.blocks.clone());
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
fn sky(w: &World, x: i32, y: i32, z: i32) -> u8 {
    Channel::Sky.get(w.light(BlockPos::new(x, y, z))) / LIGHT_STEPS
}

/// Block light level at a position, in whole levels (rounded down).
fn block_light(w: &World, x: i32, y: i32, z: i32) -> u8 {
    Channel::Block.get(w.light(BlockPos::new(x, y, z))) / LIGHT_STEPS
}

#[test]
fn open_sky_and_ground() {
    let mut f = fixture();
    f.world.insert_lit(flat(ChunkPos::new(0, 0), f.stone));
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
    f.world.insert_lit(Arc::new(b));
    f.world.insert_lit(Arc::new(a));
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
    f.world.insert_lit(flat(ChunkPos::new(0, 0), f.stone));
    let p = BlockPos::new(16, 16, GROUND + 1);
    f.world.set_block(p, f.torch).unwrap();
    assert_eq!(block_light(&f.world, 16, 16, GROUND + 1), 14);
    assert_eq!(block_light(&f.world, 20, 16, GROUND + 1), 10);
    let section = BlockPos::new(16, 16, GROUND + 1).local().section() as u8;
    assert!(f.world.take_changes().sections.contains(&SectionPos { chunk: ChunkPos::new(0, 0), index: section }));
    f.world.set_block(p, BlockState::AIR).unwrap();
    assert_eq!(block_light(&f.world, 16, 16, GROUND + 1), 0);
    assert_eq!(block_light(&f.world, 20, 16, GROUND + 1), 0);
}

#[test]
fn digging_a_shaft_lets_sky_in() {
    let mut f = fixture();
    f.world.insert_lit(flat(ChunkPos::new(0, 0), f.stone));
    for z in GROUND - 3..=GROUND {
        f.world.set_block(BlockPos::new(4, 4, z), BlockState::AIR).unwrap();
    }
    assert_eq!(sky(&f.world, 4, 4, GROUND - 3), 15);
    // Fill it back in: the shaft goes dark again.
    f.world.set_block(BlockPos::new(4, 4, GROUND), f.stone).unwrap();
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
    f.world.insert_lit(flat(ChunkPos::new(0, 0), f.stone));
    f.world.insert_lit(Arc::new(roofed));
    let c = f.world.shape().circumference_blocks();
    assert_eq!(sky(&f.world, c - 1, 5, GROUND + 1), 14);
    assert_eq!(sky(&f.world, -2, 5, GROUND + 1), 13, "non-canonical access wraps");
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
    f.world.insert_lit(Arc::new(c));
    let column = |w: &World| (GROUND + 1..=roof).map(|z| sky(w, 16, 16, z)).collect::<Vec<_>>();
    let initial = column(&f.world);
    assert_eq!(sky(&f.world, 16, 16, roof), 13);
    assert_eq!(sky(&f.world, 16, 16, roof - 1), 12);
    assert_eq!(sky(&f.world, 16, 16, roof - 2), 11);

    f.world.set_block(BlockPos::new(16, 16, roof), BlockState::AIR).unwrap();
    assert_eq!(sky(&f.world, 16, 16, GROUND + 1), 15, "full sky light straight down through the gap");
    f.world.set_block(BlockPos::new(16, 16, roof), leaves).unwrap();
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
    f.world.insert_lit(Arc::new(c));
    let steps = |w: &World, x, z, ch: Channel| ch.get(w.light(BlockPos::new(x, 16, z)));

    let at_depth = |d: i32| MAX_LIGHT - absorption * d as u8;
    assert!(absorption > 0 && absorption < LIGHT_STEPS);
    assert_eq!(steps(&f.world, 5, surface, Channel::Sky), at_depth(1));
    assert_eq!(steps(&f.world, 5, GROUND + 1, Channel::Sky), at_depth(10));
    // Out of the water into the pocket: a level per block again.
    let bottom = at_depth(10);
    assert_eq!(steps(&f.world, 16, GROUND, Channel::Sky), bottom - LIGHT_STEPS);
    assert_eq!(steps(&f.world, 17, GROUND - 1, Channel::Sky), bottom - 3 * LIGHT_STEPS, "lit sideways");

    let initial: Vec<_> = (GROUND - 1..=surface).map(|z| steps(&f.world, 16, z, Channel::Sky)).collect();
    f.world.set_block(BlockPos::new(16, 16, surface), f.stone).unwrap();
    f.world.set_block(BlockPos::new(16, 16, surface), water).unwrap();
    let after: Vec<_> = (GROUND - 1..=surface).map(|z| steps(&f.world, 16, z, Channel::Sky)).collect();
    assert_eq!(after, initial);

    // A torch on the lakebed: its light fades by a level plus the absorption per block of water.
    f.world.set_block(BlockPos::new(5, 16, GROUND + 1), f.torch).unwrap();
    let torch = content.blocks.light_emission(f.torch) * LIGHT_STEPS;
    assert_eq!(steps(&f.world, 5, GROUND + 3, Channel::Block), torch - 2 * (LIGHT_STEPS + absorption));
}

#[test]
fn breaking_brighter_emitter_keeps_dimmer_emitter_lit() {
    let content = Content::from_sources(
        r#"[
            (id: "bright", name: "Bright", shape: Cross, opaque: false, solid: false, light: 14),
            (id: "dim", name: "Dim", shape: Cross, opaque: false, solid: false, light: 8),
            (id: "stone", name: "Stone"),
        ]"#,
        "[]",
    )
    .unwrap();
    let stone = content.blocks.default_state_of("stone");
    let bright = content.blocks.default_state_of("bright");
    let dim = content.blocks.default_state_of("dim");
    let mut world = World::new(WorldShape::new(4, 4).unwrap(), content.blocks.clone());
    world.insert_lit(flat(ChunkPos::new(0, 0), stone));

    let p_bright = BlockPos::new(10, 10, GROUND + 1);
    let p_dim = BlockPos::new(11, 10, GROUND + 1);
    world.set_block(p_bright, bright).unwrap();
    world.set_block(p_dim, dim).unwrap();
    assert_eq!(block_light(&world, 11, 10, GROUND + 1), 13, "masked by adjacent bright source");
    world.set_block(p_bright, BlockState::AIR).unwrap();
    assert_eq!(block_light(&world, 11, 10, GROUND + 1), 8, "dim emitter keeps its own light");
    assert_eq!(block_light(&world, 12, 10, GROUND + 1), 7, "dim emitter re-spreads");
}

#[test]
fn breaking_roof_at_top_of_world_restores_sky_light() {
    let mut f = fixture();
    let mut c = ChunkColumn::empty(ChunkPos::new(0, 0));
    for x in 0..32 {
        for y in 0..32 {
            c.set_natural(LocalPos::new(x, y, MAX_Z - 1), f.stone);
        }
    }
    f.world.insert_lit(Arc::new(c));
    assert_eq!(sky(&f.world, 10, 10, MAX_Z - 2), 0);
    f.world.set_block(BlockPos::new(10, 10, MAX_Z - 1), BlockState::AIR).unwrap();
    assert_eq!(sky(&f.world, 10, 10, MAX_Z - 1), 15);
    assert_eq!(sky(&f.world, 10, 10, MAX_Z - 2), 15);
}

#[test]
fn empty_column_lit_after_tall_overhang_lights_it() {
    let mut f = fixture();
    // Column (0, 0) has a high overhang at z = 80; column (1, 0) is all air (below start_z).
    let mut tall = (*flat(ChunkPos::new(0, 0), f.stone)).clone();
    for x in 0..32 {
        for y in 0..32 {
            tall.set_natural(LocalPos::new(x, y, 80), f.stone);
        }
    }
    f.world.insert_lit(Arc::new(tall));
    assert_eq!(sky(&f.world, 31, 5, 79), 0);
    f.world.insert_lit(Arc::new(ChunkColumn::empty(ChunkPos::new(1, 0))));
    assert_eq!(sky(&f.world, 31, 5, 79), 14, "sky light flowed out of the all-air column");
}
