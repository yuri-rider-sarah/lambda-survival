//! The replica's predictions, confirmed and corrected by server updates (built here the way the
//! server would send them).

use super::*;
use crate::inventory::{Click, HOTBAR_START, SLOT_COUNT};
use crate::physics::step_item;
use lambda_save::player::{InventoryRecord, StackRecord};
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockPos, BlockState, ChunkColumn, ChunkPos, Face, ItemStack, LocalPos};
use std::sync::Arc;

/// A replica standing on a granite floor (z = 10) in column (0, 0), holding 5 dirt in the first
/// hotbar slot, at client tick 100.
fn replica() -> Replica {
    let content = Content::load_default().unwrap();
    let mut slots = vec![None; SLOT_COUNT];
    slots[HOTBAR_START] = Some(StackRecord { item: "dirt".into(), count: 5 });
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
    r.apply(ServerUpdate { columns: vec![Arc::new(column)], ..ServerUpdate::default() });
    r
}

/// An update including the local player's actions up to `acknowledged`.
fn update(acknowledged: u32) -> ServerUpdate {
    ServerUpdate { acknowledged, ..ServerUpdate::default() }
}

fn state(r: &Replica, name: &str) -> BlockState {
    r.content.blocks.default_state_of(name)
}

fn dirt_count(r: &Replica) -> u16 {
    r.player.inventory().held().map_or(0, |s| s.count)
}

fn dt() -> f64 {
    TICK_DURATION.as_secs_f64()
}

#[test]
fn actions_are_predicted_and_queued() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    let granite = state(&r, "granite");
    r.act(Action::Break { pos, block: granite }).unwrap();
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR), "at once");
    assert_eq!(r.player.inventory().slot(0).map(|s| s.count), Some(1), "the drop too");
    assert_eq!(
        r.take_outgoing(),
        vec![Outgoing::Action { seq: 1, tick: 100, action: Action::Break { pos, block: granite } }]
    );
    // Invalid here: not sent.
    assert!(r.act(Action::Break { pos, block: granite }).is_err());
    assert!(r.take_outgoing().is_empty());
    r.tick();
    assert!(matches!(r.take_outgoing()[..], [Outgoing::Pose { tick: 100, .. }]));
}

#[test]
fn rejected_actions_are_undone() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    r.act(Action::Break { pos, block: state(&r, "granite") }).unwrap();
    r.inventory_action(InventoryAction::DropHeld { whole_stack: false }).unwrap();
    assert_eq!(dirt_count(&r), 4);
    assert_eq!(r.items.iter().count(), 1, "a provisional item");

    // The server refused the break, and hasn't seen the throw yet.
    r.apply(ServerUpdate { rejected: vec![1], ..update(1) });
    assert_eq!(r.world.block(pos), Ok(state(&r, "granite")));
    assert_eq!(r.player.inventory().slot(0), None, "no drop");
    assert_eq!(dirt_count(&r), 4, "the throw is still pending");

    // The server accepted the throw, and says which of its items that spawned: the client's
    // predicted item takes the server's id, and keeps its state and look.
    let predicted = r.items.iter().map(|(id, _)| id).next().unwrap();
    let mut inventory = r.server_inventory.clone();
    inventory.take_held(1);
    let stack = ItemStack::new(r.content.items.by_name("dirt").unwrap(), 1);
    let body = r.items.get(predicted).unwrap().body();
    r.apply(ServerUpdate {
        inventory: Some(inventory),
        items: vec![ItemChange::Added { id: EntityId(7), stack, body, cause: Some(2) }],
        ..update(2)
    });
    assert_eq!(r.pending_count(), 0);
    assert_eq!(dirt_count(&r), 4, "the throw isn't counted twice");
    assert_eq!(r.items.iter().map(|(id, _)| id).collect::<Vec<_>>(), vec![EntityId(7)]);
    assert_eq!(r.items.get(EntityId(7)).unwrap().seed(), predicted.0, "looks the same");
    assert_eq!(r.corrected_items(), 0, "as predicted");
    r.apply(ServerUpdate { items: vec![ItemChange::Removed(EntityId(7))], ..update(2) });
    assert_eq!(r.items.iter().count(), 0);
}

#[test]
fn the_server_has_the_last_word_on_blocks() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    r.act(Action::Break { pos, block: state(&r, "granite") }).unwrap();
    // Someone else replaced the block before our action reached the server.
    let glass = state(&r, "glass");
    r.apply(ServerUpdate { blocks: vec![(pos, glass)], ..update(0) });
    assert_eq!(r.world.block(pos), Ok(glass));
    // Our action was then rejected: nothing to undo any more.
    r.apply(ServerUpdate { rejected: vec![1], ..update(1) });
    assert_eq!(r.world.block(pos), Ok(glass));
}

#[test]
fn confirmations_leave_later_predictions_alone() {
    let mut r = replica();
    let dirt = state(&r, "dirt");
    let (target, pos) = (BlockPos::new(18, 16, 10), BlockPos::new(18, 16, 11));
    let place = Action::Place { target, face: Face::Up, pos, block: dirt, replaced: BlockState::AIR, slot: 0 };
    r.act(place).unwrap();
    r.act(Action::Break { pos, block: dirt }).unwrap();
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR));
    // The server placed the block, but hasn't seen the break yet: that confirms the place, and
    // the world doesn't change.
    r.world.take_changes();
    r.apply(ServerUpdate { blocks: vec![(pos, dirt)], ..update(1) });
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR));
    assert!(r.world.take_changes().blocks.is_empty(), "nothing undone or redone");
    r.apply(ServerUpdate { blocks: vec![(pos, BlockState::AIR)], ..update(2) });
    assert_eq!((r.world.block(pos), r.pending_count()), (Ok(BlockState::AIR), 0));
    assert!(r.world.take_changes().blocks.is_empty());
}

#[test]
fn undoing_rejected_actions_rebuilds_from_before_them() {
    let mut r = replica();
    let dirt = state(&r, "dirt");
    let (target, pos) = (BlockPos::new(18, 16, 10), BlockPos::new(18, 16, 11));
    let place = Action::Place { target, face: Face::Up, pos, block: dirt, replaced: BlockState::AIR, slot: 0 };
    r.act(place).unwrap();
    r.act(Action::Break { pos, block: dirt }).unwrap();
    // Both refused (the place for a reason the client couldn't see): no block either way.
    r.apply(ServerUpdate { rejected: vec![1], ..update(1) });
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR));
    r.apply(ServerUpdate { rejected: vec![2], ..update(2) });
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR), "the break's undo doesn't bring back dirt");
}

#[test]
fn inventory_is_the_servers_with_pending_actions_on_top() {
    let mut r = replica();
    r.inventory_action(InventoryAction::Click { slot: HOTBAR_START as u8, button: Click::Primary }).unwrap();
    assert_eq!(r.player.inventory().cursor().map(|s| s.count), Some(5));
    // Meanwhile the player picked something up on the server.
    let sand = ItemStack::new(r.content.items.by_name("sand").unwrap(), 2);
    let mut inventory = r.server_inventory.clone();
    inventory.add(sand, &r.content.items);
    r.apply(ServerUpdate { inventory: Some(inventory), ..update(0) });
    assert_eq!(r.player.inventory().slot(0), Some(sand));
    assert_eq!(r.player.inventory().cursor().map(|s| s.count), Some(5), "still predicted");
}

#[test]
fn items_are_corrected_only_when_mispredicted() {
    let mut r = replica();
    // The server applies our input 4 ticks after we stamp it.
    for t in 0..10 {
        r.apply(ServerUpdate { pose_applied: Some((100 + t, 104 + t)), ..update(0) });
        r.tick();
    }
    // An item falling, as of server tick 104: brought forward to the client's present.
    let start = ItemBody::new(DVec3::new(20.5, 20.5, 30.0), DVec3::ZERO);
    let stack = ItemStack::new(r.content.items.by_name("dirt").unwrap(), 1);
    let id = EntityId(1);
    r.apply(ServerUpdate {
        tick: 104,
        items: vec![ItemChange::Added { id, stack, body: start, cause: None }],
        ..update(0)
    });
    let ahead = 110 - (104 - r.lead.get());
    let simulate = |r: &Replica, body: &mut ItemBody, ticks: i64| {
        for _ in 0..ticks {
            step_item(body, dt(), &r.world, &r.content.blocks);
        }
    };
    let mut expected = start;
    simulate(&r, &mut expected, ahead);
    assert_eq!(r.items.get(id).unwrap().body(), expected, "fell for {ahead} ticks");
    assert_eq!(r.corrected_items(), 1, "a new item counts as a correction");

    // The server's later states of it are ones the client already went through: no correction.
    for _ in 0..12 {
        r.tick();
    }
    let mut server = start;
    simulate(&r, &mut server, 6);
    r.apply(ServerUpdate { tick: 110, items: vec![ItemChange::Moved { id, body: server }], ..update(0) });
    assert_eq!(r.corrected_items(), 1);

    // Something the client didn't know about stopped the item: corrected.
    let stopped = ItemBody::new(server.pos, DVec3::ZERO);
    r.apply(ServerUpdate { tick: 116, items: vec![ItemChange::Moved { id, body: stopped }], ..update(0) });
    assert_eq!(r.corrected_items(), 2);
}
