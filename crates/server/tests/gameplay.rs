//! A player breaks, places, throws and picks up blocks through the protocol.

use glam::DVec3;
use lambda_core::inventory::{Click, HOTBAR_START, Inventory, InventoryAction, ItemStack};
use lambda_core::physics::BodyState;
use lambda_core::{BlockPos, BlockState, ChunkPos, Content, Face, WorldShape};
use lambda_protocol::{ClientEnd, ClientMessage, EntityId, Poll, Pose, ServerMessage};
use lambda_save::{WorldMeta, WorldSave};
use lambda_server::{Command, Server, ServerConfig};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// The client's view of the game, from the messages it received.
#[derive(Default)]
struct Client {
    chunks: HashSet<ChunkPos>,
    blocks: HashMap<BlockPos, BlockState>,
    inventory: Option<Inventory>,
    items: HashMap<EntityId, DVec3>,
    seq: u32,
}

struct Test {
    server: Server,
    conn: ClientEnd,
    client: Client,
    content: Content,
}

impl Test {
    fn new() -> Self {
        let content = Content::load_default().unwrap();
        let meta = WorldMeta::new("T", 1, WorldShape::new(64, 32).unwrap(), "dev");
        let config = ServerConfig { spawn_radius: 0, io_threads: 2, ..ServerConfig::default() };
        let server = Server::new(content.clone(), WorldSave::in_memory(), meta, config).unwrap();
        let conn = server.handle().connect_local();
        conn.send(ClientMessage::Hello { name: "tester".into(), load_radius: 1 });
        let mut test = Test { server, conn, client: Client::default(), content };
        test.run_until(|c| c.chunks.contains(&ChunkPos::new(0, 0)));
        test
    }

    fn tick(&mut self) {
        self.server.tick();
        while let Poll::Message(m) = self.conn.poll() {
            let c = &mut self.client;
            match m {
                ServerMessage::Chunk(column) => {
                    c.chunks.insert(column.pos());
                }
                ServerMessage::BlockChanged { pos, state } => {
                    c.blocks.insert(pos, state);
                }
                ServerMessage::Inventory { inventory, .. } => c.inventory = Some(*inventory),
                ServerMessage::ItemAdded { id, pos, .. } => assert!(c.items.insert(id, pos).is_none()),
                ServerMessage::ItemMoved { id, pos } => *c.items.get_mut(&id).expect("known item") = pos,
                ServerMessage::ItemRemoved(id) => assert!(c.items.remove(&id).is_some()),
                _ => {}
            }
        }
    }

    fn run_until(&mut self, done: impl Fn(&Client) -> bool) {
        let start = Instant::now();
        while !done(&self.client) {
            self.tick();
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn send(&self, m: ClientMessage) {
        self.conn.send(m);
    }

    fn act(&mut self, action: InventoryAction) {
        self.client.seq += 1;
        self.send(ClientMessage::Inventory { seq: self.client.seq, action });
    }

    /// Stands the player at `feet`, looking east and slightly down.
    fn stand(&self, feet: DVec3) {
        let body = BodyState::Standing;
        let eye = feet + DVec3::Z * body.eye_height();
        self.send(ClientMessage::Pose(Pose { feet, body, eye, yaw: 0.0, pitch: -0.3 }));
    }

    fn slot(&self, i: usize) -> Option<ItemStack> {
        self.client.inventory.as_ref().unwrap().slot(i)
    }
}

#[test]
fn break_place_throw_and_pick_up() {
    let mut t = Test::new();
    let blocks = t.content.blocks.clone();
    let (stone, dirt_block) = (blocks.default_state_of("granite"), blocks.default_state_of("dirt"));
    let dirt = ItemStack::new(t.content.items.by_name("dirt").unwrap(), 1);
    // A platform high above the terrain, with a dirt block on it.
    for x in 8..24 {
        for y in 8..24 {
            t.server.world_mut().set_block(BlockPos::new(x, y, 100), stone).unwrap();
        }
    }
    let target = BlockPos::new(18, 16, 101);
    t.server.world_mut().set_block(target, dirt_block).unwrap();
    t.stand(DVec3::new(16.5, 16.5, 101.0));

    // Out of reach: refused.
    let far = BlockPos::new(23, 16, 100);
    t.send(ClientMessage::BreakBlock(far));
    // Breaking puts the dirt in the first slot.
    t.send(ClientMessage::BreakBlock(target));
    t.run_until(|c| c.inventory.as_ref().is_some_and(|i| i.slot(0).is_some()));
    assert_eq!(t.client.blocks.get(&target), Some(&BlockState::AIR));
    assert_eq!(t.client.blocks.get(&far), Some(&stone), "out of reach");
    assert_eq!(t.slot(0), Some(dirt));

    // Move it to the hotbar (held) and place it back on the platform.
    t.act(InventoryAction::Click { slot: 0, button: Click::Primary });
    t.act(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary });
    t.send(ClientMessage::PlaceBlock { target: BlockPos::new(18, 16, 100), face: Face::Up });
    t.run_until(|c| c.blocks.get(&target) == Some(&dirt_block));
    t.tick();
    assert_eq!(t.slot(HOTBAR_START), None, "placing used the block up");

    // Given items land in the first slot; moved to the hotbar, they can't be placed where the
    // player stands.
    t.server.handle().send(Command::Give { item: "dirt".into(), count: 2 });
    t.run_until(|c| c.inventory.as_ref().is_some_and(|i| i.slot(0).is_some()));
    t.act(InventoryAction::Click { slot: 0, button: Click::Primary });
    t.act(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary });
    let feet_block = BlockPos::new(16, 16, 101);
    t.send(ClientMessage::PlaceBlock { target: BlockPos::new(16, 16, 100), face: Face::Up });
    t.run_until(|c| c.inventory.as_ref().is_some_and(|i| i.held().is_some()));
    for _ in 0..5 {
        t.tick();
    }
    assert!(!t.client.blocks.contains_key(&feet_block), "the player is in the way");

    // Throw one: it flies east, lands, and is picked up again once the player walks over to it
    // (after the pickup delay).
    t.act(InventoryAction::DropHeld { whole_stack: false });
    t.run_until(|c| !c.items.is_empty());
    assert_eq!(t.client.inventory.as_ref().unwrap().held(), Some(ItemStack { count: 1, ..dirt }));
    let thrown = *t.client.items.values().next().unwrap();
    assert!(thrown.x > 16.5, "thrown forward");
    for _ in 0..60 {
        t.tick();
    }
    let landed = *t.client.items.values().next().expect("not picked up while out of reach");
    assert!(landed.x > 17.0 && (landed.z - 101.0).abs() < 1e-3, "landed on the platform: {landed}");
    t.stand(DVec3::new(landed.x, landed.y, 101.0));
    t.run_until(|c| c.items.is_empty());
    t.tick();
    assert_eq!(t.client.inventory.as_ref().unwrap().held(), Some(ItemStack { count: 2, ..dirt }));

    // What doesn't fit is dropped above the middle of the block the player stands on, at their
    // level, and stays there. The player stands across two blocks, more on the second.
    t.stand(DVec3::new(19.9, 16.5, 101.0));
    t.tick(); // Commands run before client messages in a tick.
    t.server.handle().send(Command::Give { item: "dirt".into(), count: 36 * 64 });
    t.run_until(|c| !c.items.is_empty());
    for _ in 0..60 {
        t.tick();
    }
    let dropped = *t.client.items.values().next().expect("dropped, not picked up: the inventory is full");
    assert!((dropped - DVec3::new(19.5, 16.5, 101.0)).length() < 1e-3, "at the player's feet: {dropped}");
    t.server.shutdown().unwrap();
}
