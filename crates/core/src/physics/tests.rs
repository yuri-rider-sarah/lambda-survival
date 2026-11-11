use super::*;
use crate::Content;
use std::collections::HashMap;

const DT: f64 = 1.0 / 60.0;

struct TestWorld {
    blocks: HashMap<BlockPos, BlockState>,
    /// Blocks below this height are stone; everything else not listed is air.
    ground: i32,
    stone: BlockState,
}

impl BlockSource for TestWorld {
    fn block_at(&self, p: BlockPos) -> Option<BlockState> {
        if p.x > 1000 {
            return None; // "unloaded"
        }
        Some(self.blocks.get(&p).copied().unwrap_or(if p.z < self.ground { self.stone } else { BlockState::AIR }))
    }
}

fn setup() -> (Content, TestWorld) {
    let content = Content::load_default().unwrap();
    let stone = content.blocks.default_state_of("granite");
    (content, TestWorld { blocks: HashMap::new(), ground: 0, stone })
}

fn run(body: &mut Body, intent: MoveIntent, seconds: f64, world: &TestWorld, content: &Content) {
    for _ in 0..(seconds / DT).round() as usize {
        step(body, intent, DT, world, &content.blocks);
    }
}

#[test]
fn falls_and_lands_on_the_ground() {
    let (content, world) = setup();
    let mut body = Body::player(DVec3::new(0.5, 0.5, 10.0));
    run(&mut body, MoveIntent::default(), 2.0, &world, &content);
    assert!(body.on_ground);
    assert!(body.pos.z.abs() < 1e-3, "feet rest on the ground: {}", body.pos.z);
    assert_eq!(body.vel.z, 0.0);
}

#[test]
fn walks_at_walking_speed_and_stops() {
    let (content, world) = setup();
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    let east = MoveIntent { direction: DVec2::X, jump: false };
    run(&mut body, east, 1.0, &world, &content);
    assert!((body.vel.x - WALK_SPEED).abs() < 1e-9);
    assert!(body.pos.x > 0.5 + WALK_SPEED * 0.8);
    run(&mut body, MoveIntent::default(), 0.5, &world, &content);
    assert_eq!(body.vel.x, 0.0);
}

#[test]
fn walls_block_and_bodies_slide_along_them() {
    let (content, mut world) = setup();
    for y in -5..5 {
        for z in 0..3 {
            world.blocks.insert(BlockPos::new(3, y, z), world.stone);
        }
    }
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    let north_east = MoveIntent { direction: DVec2::new(1.0, 1.0).normalize(), jump: false };
    run(&mut body, north_east, 1.0, &world, &content);
    assert!((body.pos.x - (3.0 - PLAYER_HALF_WIDTH)).abs() < 1e-3, "stopped at the wall: {}", body.pos.x);
    assert!(body.pos.y > 2.0, "kept moving along it: {}", body.pos.y);
}

#[test]
fn jumps_onto_one_block_but_not_two() {
    let (content, mut world) = setup();
    world.blocks.insert(BlockPos::new(2, 0, 0), world.stone);
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    let jump_east = MoveIntent { direction: DVec2::X, jump: true };
    run(&mut body, jump_east, 1.5, &world, &content);
    assert!(body.pos.x > 2.5, "got over one block: {}", body.pos.x);

    world.blocks.insert(BlockPos::new(5, 0, 1), world.stone);
    world.blocks.insert(BlockPos::new(5, 0, 0), world.stone);
    run(&mut body, jump_east, 2.0, &world, &content);
    assert!(body.pos.x < 5.0, "blocked by two: {}", body.pos.x);
}

#[test]
fn unknown_blocks_are_solid() {
    let (content, world) = setup();
    let mut body = Body::player(DVec3::new(1000.5, 0.5, 0.0));
    run(&mut body, MoveIntent { direction: DVec2::X, jump: false }, 1.0, &world, &content);
    assert!(body.pos.x <= 1001.0 - PLAYER_HALF_WIDTH + 1e-3);
}

#[test]
fn swimming() {
    let (content, mut world) = setup();
    let water = content.blocks.default_state_of("water");
    for x in -3..3 {
        for y in -3..3 {
            for z in 0..10 {
                world.blocks.insert(BlockPos::new(x, y, z), water);
            }
        }
    }
    let mut body = Body::player(DVec3::new(0.5, 0.5, 8.0));
    run(&mut body, MoveIntent::default(), 0.5, &world, &content);
    assert!(body.submersion > 0.0);
    assert!(body.vel.z > -GRAVITY * 0.1, "sinks slowly: {}", body.vel.z);
    let z = body.pos.z;
    run(&mut body, MoveIntent { direction: DVec2::ZERO, jump: true }, 1.0, &world, &content);
    assert!(body.pos.z > z, "swims up");
    // Holding swim-up at the surface keeps the swimmer in the water, head above it.
    let swim_up = MoveIntent { direction: DVec2::ZERO, jump: true };
    let mut highest: f64 = 0.0;
    for _ in 0..600 {
        step(&mut body, swim_up, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    let surface = 10.0;
    assert!(highest < surface - 0.5, "feet stay well under the surface: {highest}");
    assert!(body.pos.z + PLAYER_EYE_HEIGHT > surface, "eyes above the surface: {}", body.pos.z);
    assert!(
        (body.pos.z - (surface - SWIM_FLOAT_DEPTH)).abs() < 0.01,
        "settles at the float depth: {} (submersion {}, vel {})",
        body.pos.z,
        body.submersion,
        body.vel.z
    );
    assert!(highest < surface - SWIM_FLOAT_DEPTH + 0.02, "without overshooting: {highest}");
}

#[test]
fn climbs_out_of_water_onto_a_bank() {
    let (content, mut world) = setup();
    let water = content.blocks.default_state_of("water");
    // Ground up to z = 2 (top at 2). For x < 0, a pool with its surface at z = 1, one block
    // below the bank, and open air above it.
    world.ground = 2;
    for x in -6..0 {
        for y in -3..3 {
            for z in -3..1 {
                world.blocks.insert(BlockPos::new(x, y, z), water);
            }
            world.blocks.insert(BlockPos::new(x, y, 1), BlockState::AIR);
        }
    }
    let mut body = Body::player(DVec3::new(-3.5, 0.5, -1.0));
    let out = MoveIntent { direction: DVec2::X, jump: true };
    run(&mut body, out, 4.0, &world, &content);
    assert!(body.pos.x > 0.5 && body.pos.z >= 2.0 - 1e-3, "on the bank: {:?}", body.pos);
}

#[test]
fn no_climbing_underwater_walls() {
    let (content, mut world) = setup();
    let water = content.blocks.default_state_of("water");
    // A deep pool (surface at z = 20) next to a wall rising far above it at x = 0.
    for x in -6..0 {
        for y in -3..3 {
            for z in 0..20 {
                world.blocks.insert(BlockPos::new(x, y, z), water);
            }
        }
    }
    for y in -3..3 {
        for z in 0..40 {
            world.blocks.insert(BlockPos::new(0, y, z), world.stone);
        }
    }
    let mut body = Body::player(DVec3::new(-2.5, 0.5, 2.0));
    let up_the_wall = MoveIntent { direction: DVec2::X, jump: true };
    let mut highest: f64 = 0.0;
    for _ in 0..600 {
        step(&mut body, up_the_wall, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    assert!(highest < 20.0 - SWIM_FLOAT_DEPTH + 0.02, "no climbing out without a bank: {highest}");
}

#[test]
fn no_climbing_into_shallower_water() {
    let (content, mut world) = setup();
    let water = content.blocks.default_state_of("water");
    // Surface at z = 0. Water two deep for x < 0 (floor top at -2), one deep for
    // 0 <= x < 30 (floor top at -1).
    world.ground = -2;
    for y in -3..3 {
        for x in -6..30 {
            world.blocks.insert(BlockPos::new(x, y, -1), water);
            if x < 0 {
                world.blocks.insert(BlockPos::new(x, y, -2), water);
            } else {
                world.blocks.insert(BlockPos::new(x, y, -2), world.stone);
            }
        }
    }
    let mut body = Body::player(DVec3::new(-2.5, 0.5, -1.5));
    let onwards = MoveIntent { direction: DVec2::X, jump: true };
    let mut highest: f64 = f64::MIN;
    for _ in 0..240 {
        step(&mut body, onwards, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    assert!(highest < -0.5, "no jump out of the water: {highest}");
    assert!(body.pos.x > 2.0, "floated over into the shallows: {:?}", body.pos);
}

#[test]
fn no_jumping_near_submerged_walls() {
    let (content, mut world) = setup();
    let water = content.blocks.default_state_of("water");
    // Deep water (surface at z = 20) with a submerged block wall at x >= 0 whose top is at
    // z = 10, well below the surface.
    world.ground = 0;
    for y in -3..3 {
        for x in -6..30 {
            for z in 0..20 {
                let b = if x >= 0 && z < 10 { world.stone } else { water };
                world.blocks.insert(BlockPos::new(x, y, z), b);
            }
        }
    }
    // Swim up along the wall, pushing against it: only ever at swimming speed, then over the
    // top once clear of it.
    let mut body = Body::player(DVec3::new(-0.5, 0.5, 2.0));
    let up_and_on = MoveIntent { direction: DVec2::X, jump: true };
    let mut largest_rise: f64 = 0.0;
    for _ in 0..600 {
        let z = body.pos.z;
        step(&mut body, up_and_on, DT, &world, &content.blocks);
        largest_rise = largest_rise.max(body.pos.z - z);
    }
    assert!(body.pos.x > 2.0, "got onto the ledge: {:?}", body.pos);
    let swim_rise = SWIM_UP_ACCELERATION / LIQUID_DRAG * DT * 1.1;
    assert!(largest_rise < swim_rise, "no faster than swimming: rose {largest_rise} in one tick");
}
