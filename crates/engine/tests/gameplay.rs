//! A player breaks, places, throws and picks up blocks; the engine reports what changed.

use glam::DVec3;
use lambda_engine::inventory::{Click, HOTBAR_START, InventoryAction};
use lambda_engine::player::{Control, HandInput, MoveInput};
use lambda_engine::{Action, Changes, Command, Engine, EngineConfig, PlayerId, PlayerInput, Refusal};
use lambda_save::{WorldMeta, WorldSave};
use lambda_world::{BlockPos, BlockState, ChunkPos, Content, Face, ItemStack, WorldShape};
use lambda_worldgen::{GenParams, Hills, WorldGenerator};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Test {
    engine: Engine,
    player: PlayerId,
    content: Content,
    /// Everything the ticks reported, merged.
    changes: Changes,
}

impl Test {
    fn new(load_radius: i32) -> Self {
        let content = Content::load_default().unwrap();
        let params = GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() };
        let generator = Arc::new(Hills::new(params, &content));
        let meta = WorldMeta::new("T", params.seed, params.shape, generator.version());
        let config = EngineConfig { spawn_radius: 0, io_threads: 2, ..EngineConfig::default() };
        let mut engine = Engine::new(content.clone(), WorldSave::in_memory(), meta, generator, config).unwrap();
        let player = engine.join("tester", load_radius, Control::Local).unwrap();
        let mut test = Test { engine, player, content, changes: Changes::default() };
        test.run_until(|t| t.changes.lit.contains(&ChunkPos::new(0, 0)));
        test
    }

    fn tick(&mut self) {
        let changes = self.engine.tick().unwrap();
        self.changes.extend(changes);
    }

    fn run_until(&mut self, done: impl Fn(&Test) -> bool) {
        let start = Instant::now();
        while !done(self) {
            self.tick();
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Stands the player at `feet`, looking east and slightly down.
    fn stand(&mut self, feet: DVec3) {
        let player = self.engine.player_mut(self.player).unwrap();
        player.place_eye(feet + DVec3::Z * player.body().eye_height());
        self.engine.set_input(self.player, PlayerInput { pitch: -0.3, ..Default::default() });
    }

    /// Uses the hands as given, looking east and `pitch` down (radians).
    fn hands(&mut self, pitch: f32, hands: HandInput) {
        self.engine.set_input(self.player, PlayerInput { pitch: -pitch, hands, ..Default::default() });
    }

    fn slot(&self, i: usize) -> Option<ItemStack> {
        self.engine.player(self.player).unwrap().inventory().slot(i)
    }

    fn held(&self) -> Option<ItemStack> {
        self.engine.player(self.player).unwrap().inventory().held()
    }

    fn act(&mut self, action: InventoryAction) {
        self.engine.inventory_action(self.player, action).unwrap();
    }

    fn items(&self) -> Vec<DVec3> {
        self.engine.entities().items().map(|(_, item)| item.pos()).collect()
    }
}

#[test]
fn break_place_throw_and_pick_up() {
    let mut t = Test::new(1);
    let blocks = t.content.blocks.clone();
    let (stone, dirt_block) = (blocks.default_state_of("granite"), blocks.default_state_of("dirt"));
    let dirt = ItemStack::new(t.content.items.by_name("dirt").unwrap(), 1);
    // A platform high above the terrain, with a dirt block on it.
    for x in 8..24 {
        for y in 8..24 {
            t.engine.world_mut().set_block(BlockPos::new(x, y, 100), stone).unwrap();
        }
    }
    let target = BlockPos::new(18, 16, 101);
    t.engine.world_mut().set_block(target, dirt_block).unwrap();
    t.stand(DVec3::new(16.5, 16.5, 101.0));
    let id = t.player;
    // From the eyes (z = 102.62), towards the middle of the top of the platform block under the
    // dirt: first the dirt's side, then, once it's gone, the platform.
    let pitch = libm::atan2f(1.62, 2.0);
    let (breaking, placing) =
        (HandInput { breaking: true, placing: false }, HandInput { breaking: false, placing: true });

    // Breaking and placing are what the hands do: an action they didn't take is refused.
    assert_eq!(t.engine.act(id, Action::Break { pos: target, block: dirt_block }), Err(Refusal::NotByHands));
    assert_eq!(t.engine.world().block(target), Ok(dirt_block));

    // Holding the button breaks the dirt, which goes in the first slot.
    t.hands(pitch, breaking);
    t.run_until(|t| t.engine.world().block(target) == Ok(BlockState::AIR));
    t.hands(pitch, HandInput::default());
    assert_eq!(t.slot(0), Some(dirt));
    t.tick();
    assert!(t.changes.blocks.iter().any(|c| c.pos == target && c.old == dirt_block && c.new == BlockState::AIR));

    // Move it to the hotbar (held) and place it back on the platform.
    t.act(InventoryAction::Click { slot: 0, button: Click::Primary });
    t.act(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary });
    t.hands(pitch, placing);
    t.tick();
    t.hands(pitch, HandInput::default());
    assert_eq!(t.engine.world().block(target), Ok(dirt_block));
    assert_eq!(t.slot(HOTBAR_START), None, "placing used the block up");

    // Given items land in the first slot; moved to the hotbar, they aren't placed where the
    // player stands.
    t.engine.execute(Command::Give { item: "dirt".into(), count: 2 }).unwrap();
    t.act(InventoryAction::Click { slot: 0, button: Click::Primary });
    t.act(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary });
    t.hands(1.5, placing);
    for _ in 0..30 {
        t.tick();
    }
    assert_eq!(t.engine.world().block(BlockPos::new(16, 16, 101)), Ok(BlockState::AIR));
    assert_eq!(t.held(), Some(ItemStack { count: 2, ..dirt }));
    let place = Action::Place {
        target: BlockPos::new(16, 16, 100),
        face: Face::Up,
        pos: BlockPos::new(16, 16, 101),
        block: dirt_block,
        replaced: BlockState::AIR,
        slot: 0,
    };
    assert_eq!(t.engine.act(id, place), Err(Refusal::NotByHands));
    t.stand(DVec3::new(16.5, 16.5, 101.0));

    // Throw one: it flies east, lands, and is picked up again once the player walks over to it
    // (after the pickup delay).
    t.act(InventoryAction::DropHeld { whole_stack: false });
    assert_eq!(t.held(), Some(ItemStack { count: 1, ..dirt }));
    t.tick();
    let thrown = t.items()[0];
    assert!(thrown.x > 16.5, "thrown forward");
    for _ in 0..60 {
        t.tick();
    }
    let landed = *t.items().first().expect("not picked up while out of reach");
    assert!(landed.x > 17.0 && (landed.z - 101.0).abs() < 1e-3, "landed on the platform: {landed}");
    t.stand(DVec3::new(landed.x, landed.y, 101.0));
    t.run_until(|t| t.items().is_empty());
    assert_eq!(t.held(), Some(ItemStack { count: 2, ..dirt }));

    // What doesn't fit is dropped above the middle of the block the player stands on, at their
    // level, and stays there. The player stands across two blocks, more on the second.
    t.stand(DVec3::new(19.9, 16.5, 101.0));
    t.engine.execute(Command::Give { item: "dirt".into(), count: 36 * 64 }).unwrap();
    for _ in 0..60 {
        t.tick();
    }
    let dropped = *t.items().first().expect("dropped, not picked up: the inventory is full");
    assert!((dropped - DVec3::new(19.5, 16.5, 101.0)).length() < 1e-3, "at the player's feet: {dropped}");
    t.engine.shutdown().unwrap();
}

#[test]
fn hands_break_blocks_while_the_button_is_held() {
    let mut t = Test::new(1);
    let stone = t.content.blocks.default_state_of("granite");
    let target = BlockPos::new(16, 16, 100);
    t.engine.world_mut().set_block(target, stone).unwrap();
    // Hovering above the block, looking straight down at it.
    t.engine.player_mut(t.player).unwrap().place_eye(DVec3::new(16.5, 16.5, 102.5));
    let input = PlayerInput {
        movement: MoveInput { fly: true, ..Default::default() },
        pitch: -1.5,
        hands: HandInput { breaking: true, placing: false },
        ..Default::default()
    };
    t.engine.set_input(t.player, input);
    t.tick();
    let player = t.engine.player(t.player).unwrap();
    assert_eq!(player.target().map(|hit| hit.pos), Some(target));
    t.run_until(|t| t.engine.world().block(target) != Ok(stone));
    assert_eq!(t.slot(0).map(|s| s.item), t.content.items.by_name("granite"));
    t.engine.shutdown().unwrap();
}

#[test]
fn columns_are_reported_as_lit_and_removed() {
    let mut t = Test::new(2);
    t.run_until(|t| t.changes.lit.len() == 13);
    let pos = BlockPos::new(3, 3, 10);
    t.engine.world_mut().set_block(pos, t.content.blocks.default_state_of("glass")).unwrap();
    t.tick();
    assert_eq!(t.changes.blocks.last().map(|c| c.pos), Some(pos));

    // Far away, the original columns are unloaded and the new ones lit.
    t.engine.player_mut(t.player).unwrap().place_eye(DVec3::new(40.0 * 32.0, 0.0, 300.0));
    t.run_until(|t| t.changes.lit.contains(&ChunkPos::new(40, 0)) && t.changes.removed.contains(&ChunkPos::new(0, 0)));
    assert!(!t.engine.world().is_loaded(ChunkPos::new(0, 0)));
    t.engine.shutdown().unwrap();
}
