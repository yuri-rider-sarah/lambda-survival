use super::*;
use lambda_save::player::{InventoryRecord, StackRecord};
use lambda_world::{Face, LocalPos};

/// A replica standing on a granite floor (z = 10) in column (0, 0), holding 5 dirt in the first
/// hotbar slot.
fn replica() -> Replica {
    let content = Content::load_default().unwrap();
    let mut slots = vec![None; crate::inventory::SLOT_COUNT];
    slots[crate::inventory::HOTBAR_START] = Some(StackRecord { item: "dirt".into(), count: 5 });
    let record = PlayerRecord {
        feet: [16.5, 16.5, 11.0],
        yaw: 0.0,
        pitch: -0.3,
        body: "standing".into(),
        flying: false,
        inventory: InventoryRecord { slots, selected: Some(0), cursor: None },
    };
    let mut r = Replica::new(content.clone(), WorldShape::new(8, 8).unwrap(), 100, PlayerId(0), "Ann", &record);
    let stone = content.blocks.default_state_of("granite");
    let mut column = ChunkColumn::empty(ChunkPos::new(0, 0));
    for x in 0..32 {
        for y in 0..32 {
            column.set_natural(LocalPos::new(x, y, 10), stone);
        }
    }
    r.insert_column(Arc::new(column));
    r
}

fn granite(r: &Replica) -> BlockState {
    r.content.blocks.default_state_of("granite")
}

fn dirt_count(r: &Replica) -> u16 {
    r.player.inventory().held().map_or(0, |s| s.count)
}

#[test]
fn actions_are_predicted_and_queued() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    r.act(Action::Break { pos, block: granite(&r) }).unwrap();
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR), "at once");
    assert_eq!(r.player.inventory().slot(0).map(|s| s.count), Some(1), "the drop too");
    assert_eq!(
        r.take_outgoing(),
        vec![Outgoing::Action { seq: 1, tick: 100, action: Action::Break { pos, block: granite(&r) } }]
    );
    // Invalid here: not sent.
    assert!(r.act(Action::Break { pos, block: granite(&r) }).is_err());
    assert!(r.take_outgoing().is_empty());
    r.tick();
    assert!(matches!(r.take_outgoing()[..], [Outgoing::Pose { tick: 100, .. }]));
}

#[test]
fn rejected_actions_are_undone() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    r.act(Action::Break { pos, block: granite(&r) }).unwrap();
    r.inventory_action(InventoryAction::DropHeld { whole_stack: false }).unwrap();
    assert_eq!(dirt_count(&r), 4);
    assert_eq!(r.items.iter().count(), 1, "a provisional item");

    r.reject(1);
    assert_eq!(r.world.block(pos), Ok(granite(&r)));
    assert_eq!(r.player.inventory().slot(0), None, "no drop");
    assert_eq!(dirt_count(&r), 4, "the throw is still pending");

    // The server accepted the throw: its own item replaces the provisional one.
    let mut inventory = r.server_inventory.clone();
    inventory.take_held(1);
    r.server_inventory(inventory, 2);
    assert_eq!(dirt_count(&r), 4, "the throw isn't counted twice");
    let body = ItemBody::new(DVec3::new(17.0, 16.5, 11.0), DVec3::ZERO);
    r.server_item(EntityId(7), r.player.inventory().held().unwrap(), body, 100);
    r.acknowledge(2);
    assert_eq!(r.pending_count(), 0);
    assert_eq!(dirt_count(&r), 4);
    assert_eq!(r.items.iter().map(|(id, _)| id).collect::<Vec<_>>(), vec![EntityId(7)]);
}

#[test]
fn the_server_has_the_last_word_on_blocks() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    r.act(Action::Break { pos, block: granite(&r) }).unwrap();
    // Someone else replaced the block before our action reached the server.
    let glass = r.content.blocks.default_state_of("glass");
    r.server_block(pos, glass, 0);
    assert_eq!(r.world.block(pos), Ok(glass));
    // Our action was then rejected: nothing to undo any more.
    r.reject(1);
    assert_eq!(r.world.block(pos), Ok(glass));
}

#[test]
fn later_actions_are_redone_on_the_servers_blocks() {
    let mut r = replica();
    let dirt = r.content.blocks.default_state_of("dirt");
    let (target, pos) = (BlockPos::new(18, 16, 10), BlockPos::new(18, 16, 11));
    let place = Action::Place { target, face: Face::Up, pos, block: dirt, replaced: BlockState::AIR, slot: 0 };
    r.act(place).unwrap();
    r.act(Action::Break { pos, block: dirt }).unwrap();
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR));
    // The server placed the block, but hasn't seen the break yet: that confirms the place, and
    // the world doesn't change.
    r.world.take_changes();
    r.server_block(pos, dirt, 1);
    r.acknowledge(1);
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR));
    assert!(r.world.take_changes().blocks.is_empty(), "nothing undone or redone");
    r.server_block(pos, BlockState::AIR, 2);
    r.acknowledge(2);
    assert_eq!((r.world.block(pos), r.pending_count()), (Ok(BlockState::AIR), 0));
}

#[test]
fn undoing_rejected_actions_rebuilds_from_before_them() {
    let mut r = replica();
    let dirt = r.content.blocks.default_state_of("dirt");
    let (target, pos) = (BlockPos::new(18, 16, 10), BlockPos::new(18, 16, 11));
    let place = Action::Place { target, face: Face::Up, pos, block: dirt, replaced: BlockState::AIR, slot: 0 };
    r.act(place).unwrap();
    r.act(Action::Break { pos, block: dirt }).unwrap();
    // Both refused (the place for a reason the client couldn't see): no block either way.
    r.reject(1);
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR));
    r.reject(2);
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR), "the break's undo doesn't bring back dirt");
}

#[test]
fn inventory_is_the_servers_with_pending_actions_on_top() {
    let mut r = replica();
    r.inventory_action(InventoryAction::Click {
        slot: crate::inventory::HOTBAR_START as u8,
        button: crate::inventory::Click::Primary,
    })
    .unwrap();
    assert_eq!(r.player.inventory().cursor().map(|s| s.count), Some(5));
    // Meanwhile the player picked something up on the server.
    let sand = ItemStack::new(r.content.items.by_name("sand").unwrap(), 2);
    let mut inventory = r.server_inventory.clone();
    inventory.add(sand, &r.content.items);
    r.server_inventory(inventory, 0);
    assert_eq!(r.player.inventory().slot(0), Some(sand));
    assert_eq!(r.player.inventory().cursor().map(|s| s.count), Some(5), "still predicted");
}

#[test]
fn items_are_brought_to_the_present() {
    let mut r = replica();
    for t in 0..10 {
        r.pose_applied(100 + t, 104 + t); // the server is 4 ticks ahead of our numbering
        r.tick();
    }
    // An item falling from the server, as of server tick 104: 10 ticks (110 − (104 − lead)) +
    // the lead behind the client's present.
    let start = DVec3::new(20.5, 20.5, 30.0);
    r.server_item(
        EntityId(1),
        ItemStack::new(r.content.items.by_name("dirt").unwrap(), 1),
        ItemBody::new(start, DVec3::ZERO),
        104,
    );
    let z = r.items.get(EntityId(1)).unwrap().pos().z;
    let mut expected = ItemBody::new(start, DVec3::ZERO);
    let ticks = 110 - (104 - r.lead.get());
    for _ in 0..ticks {
        crate::physics::step_item(
            &mut expected,
            lambda_world::time::TICK_DURATION.as_secs_f64(),
            &r.world,
            &r.content.blocks,
        );
    }
    assert!(z < 30.0 && (z - expected.pos.z).abs() < 1e-9, "fell for {ticks} ticks: {z}");
}
