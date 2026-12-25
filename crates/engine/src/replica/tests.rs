//! The replica's predictions, confirmed and corrected by server updates (built here the way the
//! server would send them).

use super::*;
use crate::entities::{EntityState, ItemState};
use crate::inventory::{Click, HOTBAR_START, SLOT_COUNT};
use crate::physics::{BodyState, ItemBody, step_item};
use crate::player::{MoveInput, PlayerState};
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockPos, BlockState, ChunkColumn, ChunkPos, Face, ItemStack, LocalPos};
use std::sync::Arc;

/// A replica standing on a granite floor (z = 10) in column (0, 0), holding 5 dirt in the first
/// hotbar slot, at client tick 100.
fn replica() -> Replica {
    let content = Content::load_default().unwrap();
    let mut player = Player::new(PlayerId(0), "Ann".into(), Control::Local, (DVec3::new(16.5, 16.5, 11.0), 0.0, -0.3));
    let dirt = ItemStack::new(content.items.by_name("dirt").unwrap(), 5);
    player.inventory.set_slot(HOTBAR_START, Some(dirt));
    player.inventory.set_selected(Some(0));
    let welcome = player.welcome();
    let mut r = Replica::new(content.clone(), WorldShape::new(8, 8).unwrap(), 100, PlayerId(0), "Ann", welcome);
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

/// Takes `action` as if the local player's hands had done it.
fn by_hands(r: &mut Replica, action: Action) -> Result<(), Refusal> {
    r.player.as_if_by_hands(action);
    r.act(action)
}

/// The state of a loose item that can be picked up and doesn't despawn.
fn item(stack: ItemStack, body: ItemBody) -> EntityState {
    EntityState::Item(ItemState { stack, body, pickup_at: 0, despawn_at: u64::MAX })
}

/// The server telling the state of entity `id` at the end of its tick `tick`.
fn entity_update(tick: u64, id: EntityId, state: EntityState) -> ServerUpdate {
    ServerUpdate { tick, entities: vec![EntityChange::State { id, state, cause: None }], ..update(0) }
}

/// How many of the named item the local player has.
fn count_of(r: &Replica, name: &str) -> u16 {
    let item = r.content.items.by_name(name).unwrap();
    let inventory = r.player.inventory();
    (0..SLOT_COUNT).filter_map(|i| inventory.slot(i)).filter(|s| s.item == item).map(|s| s.count).sum()
}

/// Where a loose item in the replica is and how it moves.
fn body_of(r: &Replica, id: EntityId) -> ItemBody {
    r.entities.get(id).and_then(|e| e.as_item()).unwrap().body()
}

/// What the server says it played back: client tick `tick`, with the player in `state`.
fn played(tick: u64, state: Option<PlayerState>) -> ServerUpdate {
    ServerUpdate { played: Some(Played { tick, at: tick + 4, wait: 2, state }), ..ServerUpdate::default() }
}

#[test]
fn actions_are_predicted_and_queued() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    let granite = state(&r, "granite");
    by_hands(&mut r, Action::Break { pos, block: granite }).unwrap();
    assert_eq!(r.world.block(pos), Ok(BlockState::AIR), "at once");
    assert_eq!(r.player.inventory().slot(0).map(|s| s.count), Some(1), "the drop too");
    assert_eq!(r.take_outgoing(), vec![Outgoing::Action { seq: 1, action: Action::Break { pos, block: granite } }]);
    // Invalid here: not sent.
    assert!(by_hands(&mut r, Action::Break { pos, block: granite }).is_err());
    assert!(r.act(Action::Break { pos: BlockPos::new(17, 16, 10), block: granite }).is_err(), "not by the hands");
    assert!(r.take_outgoing().is_empty());
    // Every tick is sent with its controls. They take effect with the tick, as on the server
    // (an action before it still sees the last tick's).
    let input = PlayerInput { pitch: 0.5, ..PlayerInput::default() };
    r.set_input(input);
    assert_ne!(r.player.input(), input);
    r.tick();
    assert_eq!(r.player.input(), input);
    assert_eq!(r.take_outgoing(), vec![Outgoing::Tick(input)]);
    r.skip_ticks(5);
    assert_eq!((r.clock(), r.take_outgoing()), (106, vec![Outgoing::Skip(5)]));
}

#[test]
fn rejected_actions_are_undone() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    let granite = state(&r, "granite");
    by_hands(&mut r, Action::Break { pos, block: granite }).unwrap();
    r.inventory_action(InventoryAction::DropHeld { whole_stack: false }).unwrap();
    assert_eq!(dirt_count(&r), 4);
    assert_eq!(r.entities.iter().count(), 1, "a provisional item");

    // The server refused the break, and hasn't seen the throw yet.
    r.apply(ServerUpdate { rejected: vec![1], ..update(1) });
    assert_eq!(r.world.block(pos), Ok(state(&r, "granite")));
    assert_eq!(r.player.inventory().slot(0), None, "no drop");
    assert_eq!(dirt_count(&r), 4, "the throw is still pending");

    // The server accepted the throw (in its tick 100, the one under way: the client's entities
    // are on its timeline), and says which of its items that spawned: the client's predicted
    // item takes the server's id, and keeps its state and look.
    let predicted = r.entities.iter().map(|(id, _)| id).next().unwrap();
    r.tick();
    r.tick();
    assert_eq!(r.entities.now(), 101, "simulated through tick 100");
    let state = r.entities.get(predicted).unwrap().state();
    let mut inventory = r.server_inventory.clone();
    inventory.take_held(1);
    r.apply(ServerUpdate {
        tick: 100,
        inventory: Some(InventoryDelta::full(&inventory)),
        entities: vec![EntityChange::State { id: EntityId(7), state, cause: Some(2) }],
        ..update(2)
    });
    assert_eq!(r.pending_count(), 0);
    assert_eq!(dirt_count(&r), 4, "the throw isn't counted twice");
    assert_eq!(r.entities.iter().map(|(id, _)| id).collect::<Vec<_>>(), vec![EntityId(7)]);
    assert_eq!(r.entities.get(EntityId(7)).unwrap().seed(), predicted.0, "looks the same");
    assert_eq!(r.corrected_entities(), 0, "as predicted");
    r.apply(ServerUpdate { entities: vec![EntityChange::Removed(EntityId(7))], ..update(2) });
    assert_eq!(r.entities.iter().count(), 0);
}

#[test]
fn the_server_has_the_last_word_on_blocks() {
    let mut r = replica();
    let pos = BlockPos::new(18, 16, 10);
    let granite = state(&r, "granite");
    by_hands(&mut r, Action::Break { pos, block: granite }).unwrap();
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
    by_hands(&mut r, place).unwrap();
    by_hands(&mut r, Action::Break { pos, block: dirt }).unwrap();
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
    by_hands(&mut r, place).unwrap();
    by_hands(&mut r, Action::Break { pos, block: dirt }).unwrap();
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
    r.apply(ServerUpdate { inventory: Some(InventoryDelta::full(&inventory)), ..update(0) });
    assert_eq!(r.player.inventory().slot(0), Some(sand));
    assert_eq!(r.player.inventory().cursor().map(|s| s.count), Some(5), "still predicted");
}

#[test]
fn entities_are_corrected_only_when_mispredicted() {
    let mut r = replica();
    // The server plays our ticks 4 ticks after we stamp them, so the client's entities run 4
    // ticks ahead of its clock.
    for t in 0..10 {
        r.apply(played(100 + t, None));
        r.tick();
    }
    assert_eq!(r.entities.now(), 113);
    // An item falling, as of the end of server tick 104: brought forward to the present.
    let start = ItemBody::new(DVec3::new(20.5, 20.5, 30.0), DVec3::ZERO);
    let stack = ItemStack::new(r.content.items.by_name("dirt").unwrap(), 1);
    let id = EntityId(1);
    r.apply(entity_update(104, id, item(stack, start)));
    let simulate = |r: &Replica, body: &mut ItemBody, ticks: u64| {
        for _ in 0..ticks {
            step_item(body, dt(), &r.world, &r.content.blocks);
        }
    };
    let mut expected = start;
    simulate(&r, &mut expected, 112 - 104);
    assert_eq!(body_of(&r, id), expected, "fell through ticks 105 to 112");
    assert_eq!(r.corrected_entities(), 1, "a new item counts as a correction");

    // The server's later states of it are the ones the client predicted for the same ticks: no
    // correction.
    for _ in 0..12 {
        r.tick();
    }
    let mut server = start;
    simulate(&r, &mut server, 6);
    r.apply(entity_update(110, id, item(stack, server)));
    assert_eq!(r.corrected_entities(), 1);
    // The same state as of another tick is a misprediction.
    r.apply(entity_update(111, id, item(stack, server)));
    assert_eq!(r.corrected_entities(), 2);

    // Something the client didn't know about stopped the item: corrected.
    let stopped = ItemBody::new(server.pos, DVec3::ZERO);
    r.apply(entity_update(116, id, item(stack, stopped)));
    assert_eq!(r.corrected_entities(), 3);
}

#[test]
fn entity_states_are_checked_however_late_they_come() {
    // At high latency the server reports on its tick T long after the client's entities have
    // passed it (here 400 ticks, more than 6 s): its report is still compared with the
    // prediction for T, and a correction still reaches the present.
    let mut r = replica();
    let stack = ItemStack::new(r.content.items.by_name("dirt").unwrap(), 1);
    let id = EntityId(1);
    let start = ItemBody::new(DVec3::new(20.5, 20.5, 30.0), DVec3::ZERO);
    r.apply(entity_update(99, id, item(stack, start)));
    for _ in 0..400 {
        r.tick();
    }
    assert_eq!(r.entities.now(), 499);
    let simulated = |r: &Replica, mut body: ItemBody, ticks: u64| {
        for _ in 0..ticks {
            step_item(&mut body, dt(), &r.world, &r.content.blocks);
        }
        body
    };
    let corrections = r.corrected_entities();
    r.apply(entity_update(105, id, item(stack, simulated(&r, start, 6))));
    assert_eq!(r.corrected_entities(), corrections, "as predicted for tick 105");

    // Something stopped it in tick 110, a little higher up: it falls from there, to the
    // present.
    let stopped = ItemBody::new(simulated(&r, start, 11).pos + DVec3::Z, DVec3::ZERO);
    r.apply(entity_update(110, id, item(stack, stopped)));
    assert_eq!(r.corrected_entities(), corrections + 1);
    assert_eq!(body_of(&r, id), simulated(&r, stopped, 498 - 110));
}

#[test]
fn a_state_left_out_as_unchanged_is_checked_too() {
    let mut r = replica();
    // An item lying on the floor (entity 2's states are due on ticks where tick + 2 is a
    // multiple of the interval: 100, 106, ...).
    let id = EntityId(2);
    let stack = ItemStack::new(r.content.items.by_name("sand").unwrap(), 1);
    let lying = item(stack, ItemBody::new(DVec3::new(18.5, 16.5, 11.0), DVec3::ZERO));
    r.apply(entity_update(99, id, lying.clone()));
    for _ in 0..3 {
        r.tick();
    }
    let server = r.entities.get(id).unwrap().state();
    // The client breaks the block under it, so it falls; but the server refuses the break.
    let pos = BlockPos::new(18, 16, 10);
    let granite = state(&r, "granite");
    by_hands(&mut r, Action::Break { pos, block: granite }).unwrap();
    for _ in 0..30 {
        r.tick();
    }
    assert!(body_of(&r, id).pos.z < 10.0, "fell through the floor");
    r.apply(ServerUpdate { tick: 103, rejected: vec![1], ..update(1) });
    assert_eq!(r.world.block(pos), Ok(state(&r, "granite")));
    let corrections = r.corrected_entities();
    // The server says nothing of the item in its update for tick 106, one of its ticks: so it
    // hasn't changed since last sent.
    r.apply(ServerUpdate { tick: 106, ..update(1) });
    assert_eq!(r.corrected_entities(), corrections + 1);
    assert_eq!(r.entities.get(id).unwrap().state(), server, "back on the floor");
}

/// Whether the replica shows the entity (an item the player picked up is still predicted, as
/// the server will have it until it plays the pickup, but not shown).
fn shown(r: &Replica, id: EntityId) -> bool {
    r.items().any(|(i, _)| i == id)
}

/// Sand lying at the player's feet, as the server told at the end of tick 99.
fn sand_at_feet(r: &mut Replica) -> (EntityId, ItemStack, ItemBody) {
    let sand = ItemStack::new(r.content.items.by_name("sand").unwrap(), 2);
    let at_feet = ItemBody::new(DVec3::new(16.5, 16.5, 11.0), DVec3::ZERO);
    let id = EntityId(2);
    r.apply(entity_update(99, id, item(sand, at_feet)));
    (id, sand, at_feet)
}

#[test]
fn pickups_are_predicted_and_confirmed() {
    let mut r = replica();
    let (id, sand, _) = sand_at_feet(&mut r);
    r.tick();
    assert!(!shown(&r, id), "picked up in tick 100");
    assert!(r.entities.get(id).is_some(), "but the server will still have it until then");
    assert_eq!(count_of(&r, "sand"), 2);
    r.tick();

    // The server played tick 100 in its tick 100, and picked the item up there too.
    let mut inventory = r.server_inventory.clone();
    inventory.add(sand, &r.content.items);
    let played = Played { tick: 100, at: 100, wait: 2, state: None };
    let removed = vec![EntityChange::Removed(id)];
    r.apply(ServerUpdate {
        tick: 100,
        inventory: Some(InventoryDelta::full(&inventory)),
        played: Some(played),
        entities: removed,
        ..update(0)
    });
    assert!(r.entities.get(id).is_none());
    assert_eq!(count_of(&r, "sand"), 2, "not counted twice");
    assert_eq!(r.corrected_entities(), 1, "only the item's appearing");
}

#[test]
fn a_pickup_isnt_undone_by_the_servers_state_from_before_it() {
    let mut r = replica();
    let (id, sand, at_feet) = sand_at_feet(&mut r);
    r.tick();
    r.tick();
    assert!(!shown(&r, id), "picked up in tick 100");

    // A state of the item from before the server played tick 100, and not the one predicted
    // (the client's timeline was out of step, say): the item is still picked up.
    let nudged = ItemBody::new(at_feet.pos + DVec3::X * 0.1, DVec3::ZERO);
    r.apply(entity_update(100, id, item(sand, nudged)));
    assert_eq!(r.corrected_entities(), 2);
    assert!(!shown(&r, id), "still picked up");
    assert_eq!(count_of(&r, "sand"), 2);
}

#[test]
fn a_pickup_someone_else_made_first_is_undone() {
    let mut r = replica();
    let (id, _, _) = sand_at_feet(&mut r);
    r.tick();
    r.tick();
    assert_eq!(count_of(&r, "sand"), 2);
    // Another player took it in server tick 100, before ours was played.
    r.apply(ServerUpdate { tick: 100, entities: vec![EntityChange::Removed(id)], ..update(0) });
    assert_eq!(count_of(&r, "sand"), 0);
    assert!(!shown(&r, id));
}

#[test]
fn pickups_follow_what_they_depend_on() {
    let mut r = replica();
    let (id, sand, at_feet) = sand_at_feet(&mut r);
    r.tick();
    r.tick();
    assert_eq!(count_of(&r, "sand"), 2);

    // The item can't be picked up yet on the server: it shows again.
    let later = EntityState::Item(ItemState { stack: sand, body: at_feet, pickup_at: 1000, despawn_at: u64::MAX });
    r.apply(entity_update(100, id, later));
    assert!(shown(&r, id));
    assert_eq!(count_of(&r, "sand"), 0);
    r.apply(entity_update(101, id, item(sand, at_feet)));
    assert!(!shown(&r, id), "it can after all");
    assert_eq!(count_of(&r, "sand"), 2);

    // The server finds the player elsewhere after tick 100 (a teleport): they never reached
    // the item.
    let here = r.player.state();
    r.player.place_eye(DVec3::new(26.5, 26.5, 12.62));
    let elsewhere = r.player.state();
    r.player.set_state(here);
    r.apply(ServerUpdate {
        tick: 102,
        played: Some(Played { tick: 100, at: 102, wait: 2, state: Some(elsewhere) }),
        ..update(0)
    });
    assert!(shown(&r, id));
    assert_eq!(count_of(&r, "sand"), 0);
}

#[test]
fn items_despawn_on_time() {
    let mut r = replica();
    let stack = ItemStack::new(r.content.items.by_name("sand").unwrap(), 1);
    let id = EntityId(1);
    let body = ItemBody::new(DVec3::new(20.5, 20.5, 11.0), DVec3::ZERO);
    let state = EntityState::Item(ItemState { stack, body, pickup_at: 0, despawn_at: 101 });
    r.apply(entity_update(99, id, state));
    r.tick();
    r.tick();
    assert!(r.entities.get(id).is_some(), "through tick 100");
    r.tick();
    assert!(r.entities.get(id).is_none(), "gone at the end of tick 101");
}

#[test]
fn the_own_player_is_corrected_only_when_mispredicted() {
    let mut r = replica();
    // Standing still on the floor: the same state tick after tick.
    for _ in 0..30 {
        r.tick();
    }
    let still = r.player.state();
    r.apply(played(110, Some(still)));
    r.apply(played(111, None));
    assert_eq!(r.corrected_player(), 0);

    // Walking east. The server's states are the client's.
    r.set_input(PlayerInput { movement: MoveInput { forward: 1.0, ..MoveInput::default() }, ..r.player.input() });
    let mut states = Vec::new();
    for _ in 0..10 {
        let tick = r.clock();
        r.tick();
        states.push((tick, r.player.state()));
    }
    let (tick, state) = states[4];
    r.apply(played(tick, Some(state)));
    assert_eq!(r.corrected_player(), 0);
    assert_eq!(r.player.state(), states[9].1, "untouched");

    // Something the client didn't know about held the player back three ticks: the client takes
    // the server's state, and walks on from there with the controls it had.
    let held_back = states[3].1;
    r.apply(played(states[6].0, Some(held_back)));
    assert_eq!(r.corrected_player(), 1);
    let mut twin = replica();
    twin.player.set_state(held_back);
    twin.set_input(r.player.input());
    let mut resimulated = Vec::new();
    for _ in 7..10 {
        twin.tick();
        resimulated.push(twin.player.state());
    }
    assert_eq!(r.player.state(), resimulated[2], "re-simulated from the server's state");
    assert_ne!(r.player.state(), states[9].1);
    // From then on, the server's states are the re-simulated ones.
    r.apply(played(states[8].0, Some(resimulated[1])));
    assert_eq!(r.corrected_player(), 1);

    // A teleport while playback waits: the same tick again, in another state.
    twin.player.place_eye(DVec3::new(20.5, 20.5, 12.62));
    r.apply(played(states[8].0, Some(twin.player.state())));
    assert_eq!(r.corrected_player(), 2);
    assert_eq!(r.player.eye().x.floor(), 20.0, "{:?}", r.player.eye());
}

#[test]
fn other_players_interpolate_smoothly_across_a_frame() {
    let mut r = replica();
    let bob = PlayerId(1);
    let pose_at = |x: f64| Appearance {
        pose: Pose {
            feet: DVec3::new(x, 16.5, 11.0),
            body: BodyState::Standing,
            eye: DVec3::new(x, 16.5, 12.62),
            yaw: 0.0,
            pitch: 0.0,
            breaking: None,
            swing: None,
        },
        held: None,
    };
    // Feed steady updates through `receive` + `tick` so playout runs normally.
    for i in 0..5u64 {
        let mut players = Vec::new();
        if i == 0 {
            players.push(PlayerChange::Entered { id: bob, name: "Bob".into() });
        }
        players.push(PlayerChange::Seen { id: bob, appearance: pose_at(10.0 + i as f64) });
        r.receive(ServerUpdate { tick: 100 + i, players, ..ServerUpdate::default() });
        r.tick();
    }
    // After the last tick, `clock` in a rendered frame runs from `r.clock()` to `r.clock() + 1`.
    let c = r.clock() as f64;
    let x_start = r.others(c)[0].1.pose.feet.x;
    let x_mid = r.others(c + 0.5)[0].1.pose.feet.x;
    let x_end = r.others(c + 1.0)[0].1.pose.feet.x;
    assert!((x_mid - (x_start + 0.5)).abs() < 1e-6, "start={x_start}, mid={x_mid}, end={x_end}");
    assert!((x_end - (x_start + 1.0)).abs() < 1e-6, "start={x_start}, mid={x_mid}, end={x_end}");
}
