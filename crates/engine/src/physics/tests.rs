use super::*;
use lambda_world::Content;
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
fn a_jump_lasts_until_it_touches_down() {
    let (content, mut world) = setup();
    let jump = MoveIntent { vertical: UpDown::UP, ..Default::default() };
    // From the ground until landing.
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    step(&mut body, jump, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Jumping);
    run(&mut body, MoveIntent::default(), 1.0, &world, &content);
    assert_eq!(body.state, BodyState::Standing);
    assert!(body.on_ground);

    // Against a ceiling 2 blocks up: ends at the bump, well before landing.
    world.blocks.insert(BlockPos::new(0, 0, 2), world.stone);
    step(&mut body, jump, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Jumping);
    let mut ticks = 0;
    while body.state == BodyState::Jumping {
        step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
        ticks += 1;
    }
    assert!(!body.on_ground && ticks < 10, "ended at the ceiling after {ticks} ticks");
}

/// Jumps from the ground with Space held, then lands with `in_the_air` held. Returns how long
/// after landing (s) the next jump starts with Space held.
fn time_to_rejump(in_the_air: MoveIntent) -> f64 {
    let (content, world) = setup();
    let jump = MoveIntent { vertical: UpDown::UP, ..Default::default() };
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    step(&mut body, jump, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Jumping);
    while body.state == BodyState::Jumping {
        step(&mut body, in_the_air, DT, &world, &content.blocks);
    }
    let mut waited = 0.0;
    loop {
        step(&mut body, jump, DT, &world, &content.blocks);
        if body.state == BodyState::Jumping {
            return waited;
        }
        waited += DT;
        assert!(waited < 1.0, "never jumped again");
    }
}

#[test]
fn holding_space_through_a_jump_delays_the_next() {
    let held = time_to_rejump(MoveIntent { vertical: UpDown::UP, ..Default::default() });
    assert!((held - REJUMP_DELAY).abs() <= DT, "waited {held}");
    let released = time_to_rejump(MoveIntent::default());
    assert_eq!(released, 0.0, "jumps straight away if Space was pressed again");
}

#[test]
fn walks_at_walking_speed_and_stops() {
    let (content, world) = setup();
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    let east = MoveIntent { direction: DVec2::X, vertical: UpDown::NEITHER };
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
    let north_east = MoveIntent { direction: DVec2::new(1.0, 1.0).normalize(), vertical: UpDown::NEITHER };
    run(&mut body, north_east, 1.0, &world, &content);
    assert!((body.pos.x - (3.0 - PLAYER_HALF_WIDTH)).abs() < 1e-3, "stopped at the wall: {}", body.pos.x);
    assert!(body.pos.y > 2.0, "kept moving along it: {}", body.pos.y);
}

#[test]
fn jumps_onto_one_block_but_not_two() {
    let (content, mut world) = setup();
    world.blocks.insert(BlockPos::new(2, 0, 0), world.stone);
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    let jump_east = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
    run(&mut body, jump_east, 1.5, &world, &content);
    assert!(body.pos.x > 2.5, "got over one block: {}", body.pos.x);

    world.blocks.insert(BlockPos::new(5, 0, 1), world.stone);
    world.blocks.insert(BlockPos::new(5, 0, 0), world.stone);
    // From the ground (a jump from the first block's top would clear two).
    body = Body::player(DVec3::new(3.5, 0.5, 0.0));
    run(&mut body, jump_east, 2.0, &world, &content);
    assert!(body.pos.x < 5.0, "blocked by two: {}", body.pos.x);
}

#[test]
fn unknown_blocks_are_solid() {
    let (content, world) = setup();
    let mut body = Body::player(DVec3::new(1000.5, 0.5, 0.0));
    run(&mut body, MoveIntent { direction: DVec2::X, vertical: UpDown::NEITHER }, 1.0, &world, &content);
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
    run(&mut body, MoveIntent { direction: DVec2::ZERO, vertical: UpDown::UP }, 1.0, &world, &content);
    assert!(body.pos.z > z, "swims up");
    // Holding swim-up at the surface keeps the swimmer in the water, head above it.
    let swim_up = MoveIntent { direction: DVec2::ZERO, vertical: UpDown::UP };
    let mut highest: f64 = 0.0;
    for _ in 0..600 {
        step(&mut body, swim_up, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    let surface = 10.0;
    assert_eq!(body.state, BodyState::Swimming);
    assert!(body.pos.z + body.eye_height() > surface, "eyes above the surface: {}", body.pos.z);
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
fn no_jumping_against_walls_without_a_bank() {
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
    let up_the_wall = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
    let mut highest: f64 = 0.0;
    for _ in 0..600 {
        step(&mut body, up_the_wall, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    assert!(highest < 20.0 - SWIM_FLOAT_DEPTH + 0.02, "no jumping without a bank: {highest}");
}

#[test]
fn floats_into_shallower_water() {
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
    let onwards = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
    let mut highest: f64 = f64::MIN;
    for _ in 0..240 {
        step(&mut body, onwards, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    assert!(highest < -SWIM_FLOAT_DEPTH + 0.02, "no jump out of the water: {highest}");
    assert!(body.pos.x > 2.0, "floated over into the shallows: {:?}", body.pos);
    assert_eq!(body.state, BodyState::Swimming, "still swimming while swimming up");

    // Letting go of Space stands the swimmer on the floor of the shallows, and they wade on.
    let wade = MoveIntent { direction: DVec2::X, vertical: UpDown::NEITHER };
    step(&mut body, wade, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Standing);
    assert!((body.pos.z + 1.0).abs() < 1e-3, "on the floor: {}", body.pos.z);
    let x = body.pos.x;
    run(&mut body, wade, 1.0, &world, &content);
    assert!(body.pos.x > x + SWIM_SPEED * 0.8, "wades at swimming speed: {}", body.pos.x - x);
    assert_eq!(body.state, BodyState::Standing);
}

/// A pool with its surface at z = 0 and its floor at z = -`depth`, everywhere around the
/// origin.
fn pool(depth: i32) -> (Content, TestWorld) {
    let (content, mut world) = setup();
    let water = content.blocks.default_state_of("water");
    world.ground = -depth;
    for x in -20..20 {
        for y in -20..20 {
            for z in -depth..0 {
                world.blocks.insert(BlockPos::new(x, y, z), water);
            }
        }
    }
    (content, world)
}

#[test]
fn swims_only_while_swimming_up_or_diving() {
    let (content, world) = pool(5);
    let mut body = Body::player(DVec3::new(0.5, 0.5, -2.0));
    let eyes = |body: &Body| body.pos.z + body.eye_height();

    // Sinking: standing, all the way to the bottom.
    run(&mut body, MoveIntent::default(), 0.5, &world, &content);
    assert_eq!(body.state, BodyState::Standing);
    let z = body.pos.z;
    run(&mut body, MoveIntent::default(), 5.0, &world, &content);
    assert!(body.pos.z < z, "sank");
    assert!(body.on_ground && (body.pos.z + 5.0).abs() < 1e-3, "on the bottom: {:?}", body);
    assert_eq!(body.state, BodyState::Standing);

    // Swimming up lies down, keeping the eyes level (give or take the kick off the bottom).
    let up = MoveIntent { vertical: UpDown::UP, ..Default::default() };
    let eye = eyes(&body);
    step(&mut body, up, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Swimming);
    let rise = eyes(&body) - eye;
    assert!(rise > -0.01 && rise < liquid::kick_speed() * DT + 0.01, "eyes stay put: rose {rise}");
    run(&mut body, up, 1.0, &world, &content);

    // Letting go stands up again mid-water, eyes level.
    let eye = eyes(&body);
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Standing);
    assert!((eyes(&body) - eye).abs() < 0.05, "eyes stay put");

    // So does diving.
    step(&mut body, MoveIntent { vertical: UpDown::DOWN, ..Default::default() }, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Swimming);
}

#[test]
fn wades_in_shallow_water() {
    let (content, world) = pool(1);
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    run(&mut body, MoveIntent::default(), 1.0, &world, &content);
    assert_eq!(body.state, BodyState::Standing);
    assert!(body.on_ground && (body.pos.z + 1.0).abs() < 1e-3, "standing on the floor: {}", body.pos.z);
}

#[test]
fn swimming_up_in_shallows_jumps_without_lowering_the_eyes() {
    let (content, world) = pool(1);
    let mut body = Body::player(DVec3::new(0.5, 0.5, -1.0));
    run(&mut body, MoveIntent::default(), 0.2, &world, &content);
    let eye = body.pos.z + body.eye_height();
    let up = MoveIntent { vertical: UpDown::UP, ..Default::default() };
    let (mut lowest, mut highest) = (f64::MAX, f64::MIN);
    for _ in 0..60 {
        step(&mut body, up, DT, &world, &content.blocks);
        assert_ne!(body.state, BodyState::Swimming);
        lowest = lowest.min(body.pos.z + body.eye_height());
        highest = highest.max(body.pos.z);
    }
    assert!(lowest > eye - 1e-3, "eyes never drop: {lowest} vs {eye}");
    assert!(highest > -0.5, "jumped: {highest}");
}

#[test]
fn swimming_follows_the_last_pressed_of_up_and_down() {
    let (content, world) = pool(10);
    let mut body = Body::player(DVec3::new(0.5, 0.5, -5.0));
    let both = |up_last| MoveIntent { vertical: UpDown { up: true, down: true, up_last }, ..Default::default() };
    run(&mut body, both(true), 1.0, &world, &content);
    assert!(body.vel.z > 0.5, "Space pressed last: rising at {}", body.vel.z);
    run(&mut body, both(false), 1.0, &world, &content);
    assert!(body.vel.z < -0.5, "Shift pressed last: diving at {}", body.vel.z);
    assert_eq!(body.state, BodyState::Swimming);
}

#[test]
fn swimmers_kick_off_the_bottom() {
    let (content, world) = pool(10);
    let up = MoveIntent { vertical: UpDown::UP, ..Default::default() };
    // Standing on the bottom.
    let mut body = Body::player(DVec3::new(0.5, 0.5, -10.0));
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    assert!(body.on_ground);
    step(&mut body, up, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Swimming);
    assert!(body.vel.z > liquid::kick_speed() * 0.8, "kicked off: {}", body.vel.z);
    // Once only: it slows to swimming speed.
    run(&mut body, up, 1.0, &world, &content);
    let swim_rise = (SWIM_UP_ACCELERATION - GRAVITY * LIQUID_GRAVITY_FACTOR) / LIQUID_DRAG;
    assert!(body.vel.z < swim_rise * 1.05, "back to swimming speed: {}", body.vel.z);

    // Swimming down onto the bottom, then up again.
    let down = MoveIntent { vertical: UpDown::DOWN, ..Default::default() };
    run(&mut body, down, 3.0, &world, &content);
    assert!(body.on_ground && body.state == BodyState::Swimming);
    step(&mut body, up, DT, &world, &content.blocks);
    assert!(body.vel.z > liquid::kick_speed() * 0.8, "kicked off again: {}", body.vel.z);
}

#[test]
fn diving_sinks_faster() {
    let sink = |dive| {
        let (content, world) = pool(30);
        let mut body = Body::player(DVec3::new(0.5, 0.5, -3.0));
        run(
            &mut body,
            MoveIntent { vertical: if dive { UpDown::DOWN } else { UpDown::NEITHER }, ..Default::default() },
            2.0,
            &world,
            &content,
        );
        -3.0 - body.pos.z
    };
    let (sinking, diving) = (sink(false), sink(true));
    assert!(diving > sinking * 1.4, "diving {diving} vs sinking {sinking}");
}

#[test]
fn swims_through_one_block_gaps_and_stands_up_when_there_is_room() {
    // Water two deep (surface at z = 0, floor at -2), with a stone ceiling over -1..0 for
    // 0 <= x < 8, leaving a one-block gap at the bottom. The gap is flooded for x < 4 and dry
    // after that; at x >= 8 it opens into dry air.
    let (content, mut world) = pool(2);
    for y in -20..20 {
        for x in 0..8 {
            world.blocks.insert(BlockPos::new(x, y, -1), world.stone);
        }
        for x in 4..20 {
            world.blocks.insert(BlockPos::new(x, y, -2), BlockState::AIR);
        }
        for x in 8..20 {
            world.blocks.insert(BlockPos::new(x, y, -1), BlockState::AIR);
        }
    }
    // Standing on the bottom, then diving through.
    let mut body = Body::player(DVec3::new(-2.5, 0.5, -2.0));
    let east = MoveIntent { direction: DVec2::X, vertical: UpDown::DOWN };
    step(&mut body, east, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Swimming);
    run(&mut body, east, 3.0, &world, &content);
    assert!(body.pos.x > 4.5, "through the gap: {:?}", body.pos);
    // Letting go of Shift in the dry tunnel: crawling until there's room to stand.
    let east = MoveIntent { direction: DVec2::X, ..Default::default() };
    for _ in 0..(4.0 / DT) as usize {
        step(&mut body, east, DT, &world, &content.blocks);
        if body.pos.x < 8.0 - PLAYER_HALF_WIDTH && body.submersion == 0.0 {
            assert_eq!(body.state, BodyState::Crawling, "crawls under the tunnel roof");
        }
    }
    assert!(body.pos.x > 8.5, "through the tunnel: {:?}", body.pos);
    assert_eq!(body.state, BodyState::Standing, "stood up in the room");
}

/// One-deep shallows (surface at z = 0, floor at -1) next to a bank at x >= 0 with its top at
/// `top`.
fn shallows_with_bank(top: i32) -> (Content, TestWorld) {
    let (content, mut world) = pool(1);
    for y in -20..20 {
        for x in 0..20 {
            for z in -1..top {
                world.blocks.insert(BlockPos::new(x, y, z), world.stone);
            }
        }
    }
    (content, world)
}

#[test]
fn jumps_out_of_shallows_onto_a_low_bank() {
    let (content, world) = shallows_with_bank(0);
    let mut body = Body::player(DVec3::new(-2.5, 0.5, -1.0));
    run(&mut body, MoveIntent { direction: DVec2::X, vertical: UpDown::UP }, 3.0, &world, &content);
    assert!(body.pos.x > 0.5 && body.pos.z > -1e-3, "on the bank: {:?}", body.pos);
}

#[test]
fn jumps_out_while_sinking_into_shallows() {
    // Falling into one-deep shallows next to a level bank, holding Space and pushing against
    // it: out before reaching the bottom.
    let (content, world) = shallows_with_bank(0);
    let mut body = Body::player(DVec3::new(-0.3 - 1e-3, 0.5, 1.0));
    let out = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
    let mut lowest: f64 = f64::MAX;
    for _ in 0..120 {
        step(&mut body, out, DT, &world, &content.blocks);
        lowest = lowest.min(body.pos.z);
        if body.on_ground && body.pos.x > 0.0 {
            break;
        }
    }
    assert!(body.pos.x > 0.0 && body.pos.z.abs() < 1e-3, "on the bank: {:?}", body.pos);
    assert!(lowest > -1.0 + 0.05, "jumped before the bottom: {lowest}");
}

/// Deep water (surface at z = 0) for x < 0, and a bank at x >= 0 with its top level with the
/// surface. With `overhang`, a stone roof over the bank leaves only a one-block gap on it.
fn deep_water_with_level_bank(overhang: bool) -> (Content, TestWorld) {
    let (content, mut world) = pool(3);
    for y in -20..20 {
        for x in 0..20 {
            for z in -3..0 {
                world.blocks.insert(BlockPos::new(x, y, z), world.stone);
            }
            if overhang {
                world.blocks.insert(BlockPos::new(x, y, 1), world.stone);
            }
        }
    }
    (content, world)
}

/// Swims up to the bank and jumps out, holding `while_jumping` from take-off until landing.
/// Checks the swimmer goes straight to climbing out, no higher than a jump. Returns the body
/// once it has landed on the bank.
fn climb_out(world: &TestWorld, content: &Content, while_jumping: MoveIntent) -> Body {
    let mut body = Body::player(DVec3::new(-2.5, 0.5, -1.0));
    let out = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
    let mut previous = body.state;
    for _ in 0..600 {
        let intent = if body.state == BodyState::ClimbingOut { while_jumping } else { out };
        step(&mut body, intent, DT, world, &content.blocks);
        if previous == BodyState::Swimming && body.state != BodyState::Swimming {
            assert_eq!(body.state, BodyState::ClimbingOut, "jumps straight out of swimming");
        }
        previous = body.state;
        assert!(body.pos.z < -SWIM_FLOAT_DEPTH + JUMP_HEIGHT, "no higher than a jump: {:?}", body.pos);
        if body.pos.x > 0.0 && body.on_ground {
            assert!(body.pos.z.abs() < 1e-3, "on the bank: {:?}", body.pos);
            return body;
        }
    }
    panic!("never got out: {body:?}");
}

#[test]
fn climbs_out_onto_a_level_bank_standing_or_crawling() {
    let east = MoveIntent { direction: DVec2::X, ..Default::default() };
    let (content, world) = deep_water_with_level_bank(false);
    assert_eq!(climb_out(&world, &content, east).state, BodyState::Standing);
    let crawl_east = MoveIntent { vertical: UpDown::DOWN, ..east };
    assert_eq!(climb_out(&world, &content, crawl_east).state, BodyState::Crawling, "Shift held");
    // Under an overhang: no room to stand.
    let (content, world) = deep_water_with_level_bank(true);
    assert_eq!(climb_out(&world, &content, east).state, BodyState::Crawling, "no room");
}

#[test]
fn crawls_with_shift_and_stands_up_without() {
    let (content, world) = setup();
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    let crawl = MoveIntent { direction: DVec2::X, vertical: UpDown::DOWN };
    step(&mut body, crawl, DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Crawling);
    assert!(body.pos.z.abs() < 1e-3, "feet stay put: {}", body.pos.z);
    run(&mut body, crawl, 1.0, &world, &content);
    assert!((body.vel.x - CRAWL_SPEED).abs() < 1e-9, "crawling speed: {}", body.vel.x);
    // Pressing Space while crawling doesn't jump or stand up.
    step(
        &mut body,
        MoveIntent { vertical: UpDown { up: true, down: true, up_last: true }, ..crawl },
        DT,
        &world,
        &content.blocks,
    );
    assert_eq!(body.state, BodyState::Crawling);
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    assert_eq!(body.state, BodyState::Standing);
}

#[test]
fn crawlers_dont_fall_off_edges() {
    // A platform at x < 3 (top at z = 0) with a drop to z = -5 beyond it.
    let (content, mut world) = setup();
    world.ground = -5;
    for x in -20..3 {
        for y in -20..20 {
            for z in -5..0 {
                world.blocks.insert(BlockPos::new(x, y, z), world.stone);
            }
        }
    }
    let mut body = Body::player(DVec3::new(0.5, 0.5, 0.0));
    step(&mut body, MoveIntent::default(), DT, &world, &content.blocks);
    // Crawling diagonally at the edge: stops at it, and slides along it.
    let crawl = MoveIntent { direction: DVec2::new(1.0, 1.0).normalize(), vertical: UpDown::DOWN };
    run(&mut body, crawl, 4.0, &world, &content);
    assert_eq!(body.state, BodyState::Crawling);
    assert!(body.on_ground && body.pos.z.abs() < 1e-3, "still on the platform: {:?}", body.pos);
    assert!(body.pos.x > 3.0 && body.pos.x < 3.0 + PLAYER_HALF_WIDTH, "at the very edge: {}", body.pos.x);
    assert!(body.pos.y > 3.0, "slid along the edge: {}", body.pos.y);
    // Pressing Space too drops off it, still crawling.
    let drop = MoveIntent { direction: DVec2::X, vertical: UpDown { up: true, down: true, up_last: true } };
    run(&mut body, drop, 1.0, &world, &content);
    assert!(body.on_ground && (body.pos.z + 5.0).abs() < 1e-3, "dropped down: {:?}", body.pos);
    assert_eq!(body.state, BodyState::Crawling);
}

#[test]
fn no_getting_out_onto_banks_higher_than_a_jump() {
    let (content, world) = shallows_with_bank(1);
    // Standing and jumping.
    let mut body = Body::player(DVec3::new(-2.5, 0.5, -1.0));
    let jump_east = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
    run(&mut body, jump_east, 3.0, &world, &content);
    assert!(body.pos.x < 0.0, "still in the water: {:?}", body.pos);
    // Lying down (diving), then swimming up against the bank.
    step(
        &mut body,
        MoveIntent { vertical: UpDown { up: true, down: true, up_last: false }, ..jump_east },
        DT,
        &world,
        &content.blocks,
    );
    assert_eq!(body.state, BodyState::Swimming);
    let mut highest: f64 = f64::MIN;
    for _ in 0..180 {
        step(&mut body, jump_east, DT, &world, &content.blocks);
        highest = highest.max(body.pos.z);
    }
    assert!(body.pos.x < 0.0, "still in the water: {:?}", body.pos);
    assert!(highest < -SWIM_FLOAT_DEPTH + 0.02, "no pointless jumps: {highest}");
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
    let mut body = Body { state: BodyState::Swimming, ..Body::player(DVec3::new(-0.5, 0.5, 2.0)) };
    let up_and_on = MoveIntent { direction: DVec2::X, vertical: UpDown::UP };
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
