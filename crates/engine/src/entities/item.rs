//! Loose items in the world: thrown by players, or dropped at their feet when something doesn't
//! fit in their inventory. They fall and slide ([`step_item`]), are picked up by players who
//! walk over them (at the end of the player's tick: see [`Entities::pick_up`]), and despawn
//! after a while. Clients predict all of it.
//!
//! Loose items aren't saved yet: they are lost when the engine stops.

use super::{Entities, Entity, EntityId};
use crate::physics::{BlockSource, ItemBody, PLAYER_HALF_WIDTH, step_item};
use crate::player::{Player, Pose};
use crate::world::World;
use glam::DVec3;
use lambda_save::LooseItemRecord;
use lambda_save::player::StackRecord;
use lambda_world::time::{TICK_DURATION, ticks};
use lambda_world::{BlockPos, BlockRegistry, ChunkPos, Content, ItemRegistry, ItemStack, WorldShape};
use serde::{Deserialize, Serialize};

/// How long a loose item lasts before it despawns (ticks).
const ITEM_LIFETIME: u64 = ticks(300.0);
/// How long after being thrown an item can't be picked up (ticks), so it gets clear of the
/// player who threw it.
const PICKUP_DELAY: u64 = ticks(2.0);
/// How far around a player's box items are picked up: horizontally and vertically (blocks).
const PICKUP_REACH_HORIZONTAL: f64 = 1.0;
const PICKUP_REACH_VERTICAL: f64 = 0.5;
/// Speed of a thrown item along the look direction, and extra upward speed (blocks/s).
const THROW_SPEED: f64 = 5.0;
const THROW_LIFT: f64 = 1.5;
/// How far below the feet a block counts as what the player stands on (blocks), when dropping
/// items at their feet.
const SUPPORT_SEARCH_DEPTH: f64 = 0.01;
/// Thrown items start this far below the eyes (blocks), about where the hands are.
const THROW_HEIGHT_BELOW_EYES: f64 = 0.3;

pub struct LooseItem {
    /// X is kept canonical.
    state: ItemState,
    /// See [`Entity::seed`](super::Entity::seed).
    seed: u64,
}

/// What clients are told about a loose item: all of it, so clients predict it whole. When it
/// can be picked up and when it despawns are server ticks, not countdowns, so the state of an
/// item lying still doesn't change.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemState {
    pub stack: ItemStack,
    pub body: ItemBody,
    /// The first tick it can be picked up in.
    pub pickup_at: u64,
    /// The tick at the end of which it despawns.
    pub despawn_at: u64,
}

impl LooseItem {
    pub(super) fn new(state: ItemState, seed: u64) -> Self {
        Self { state, seed }
    }

    pub(super) fn state(&self) -> ItemState {
        self.state
    }

    pub fn stack(&self) -> ItemStack {
        self.state.stack
    }

    /// Bottom centre of the item's box. X is canonical.
    pub fn pos(&self) -> DVec3 {
        self.state.body.pos
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Where it is and how it moves.
    pub fn body(&self) -> ItemBody {
        self.state.body
    }

    /// The canonical column the item is in.
    pub fn chunk(&self, shape: WorldShape) -> ChunkPos {
        let p = self.state.body.pos;
        shape.chunk_at(p.x, p.y)
    }

    /// Serialises this item for atomic persistence.
    pub(super) fn to_record(&self, items: &ItemRegistry) -> LooseItemRecord {
        LooseItemRecord {
            stack: StackRecord { item: items.get(self.state.stack.item).id.clone(), count: self.state.stack.count },
            pos: self.state.body.pos.to_array(),
            vel: self.state.body.vel.to_array(),
            on_ground: self.state.body.on_ground,
            pickup_at: self.state.pickup_at,
            despawn_at: self.state.despawn_at,
        }
    }

    /// Moves the item through tick `tick`, if its column is loaded. Returns whether it is still
    /// there (it despawns at the end of its last tick).
    pub(super) fn step(&mut self, world: &World, content: &Content, tick: u64) -> bool {
        if world.is_loaded(self.chunk(world.shape())) {
            let body = &mut self.state.body;
            step_item(body, TICK_DURATION.as_secs_f64(), world, &content.blocks);
            body.pos.x = world.shape().wrap_x_f64(body.pos.x);
        }
        tick < self.state.despawn_at
    }
}

impl Entities {
    /// Throws a stack from a player's hands in the direction they look.
    pub(crate) fn throw_item(&mut self, shape: WorldShape, stack: ItemStack, pose: &Pose) -> EntityId {
        let start = pose.eye - DVec3::Z * THROW_HEIGHT_BELOW_EYES;
        let velocity = pose.look() * THROW_SPEED + DVec3::Z * THROW_LIFT;
        self.spawn_item(shape, stack, start, velocity)
    }

    /// Drops a stack that doesn't fit in a player's inventory: it doesn't fly anywhere, but lands
    /// on the player's level, above the middle of the block they stand on (the one under their
    /// box nearest their feet), or of the block they are in if nothing is under them.
    pub(crate) fn drop_item_at_feet(
        &mut self,
        world: &World,
        blocks: &BlockRegistry,
        stack: ItemStack,
        pose: &Pose,
    ) -> EntityId {
        let feet = pose.feet;
        let below = (feet.z - SUPPORT_SEARCH_DEPTH).floor() as i32;
        let mut support: Option<(f64, BlockPos)> = None;
        for dy in [-PLAYER_HALF_WIDTH, PLAYER_HALF_WIDTH] {
            for dx in [-PLAYER_HALF_WIDTH, PLAYER_HALF_WIDTH] {
                let pos = BlockPos::new((feet.x + dx).floor() as i32, (feet.y + dy).floor() as i32, below);
                let solid = world.block_at(pos).is_none_or(|s| blocks.is_solid(s));
                let centre = DVec3::new(pos.x as f64 + 0.5, pos.y as f64 + 0.5, feet.z);
                let distance = centre.distance_squared(feet);
                if solid && support.is_none_or(|(d, _)| distance < d) {
                    support = Some((distance, pos));
                }
            }
        }
        let start = match support {
            Some((_, pos)) => DVec3::new(pos.x as f64 + 0.5, pos.y as f64 + 0.5, (pos.z + 1) as f64),
            None => DVec3::new(feet.x.floor() + 0.5, feet.y.floor() + 0.5, feet.z),
        };
        self.spawn_item(world.shape(), stack, start, DVec3::ZERO)
    }

    fn spawn_item(&mut self, shape: WorldShape, stack: ItemStack, pos: DVec3, vel: DVec3) -> EntityId {
        let pos = DVec3::new(shape.wrap_x_f64(pos.x), pos.y, pos.z);
        let state = ItemState {
            stack,
            body: ItemBody::new(pos, vel),
            pickup_at: self.now() + PICKUP_DELAY,
            despawn_at: self.now() + ITEM_LIFETIME,
        };
        self.spawn(|seed| Entity::Item(LooseItem::new(state, seed)))
    }

    /// Restores a saved loose item if its item id is still registered and coordinates are valid.
    pub(super) fn restore_item(&mut self, record: &LooseItemRecord, shape: WorldShape, items: &ItemRegistry) {
        let Some(item) = items.by_name(&record.stack.item) else {
            log::warn!("dropping saved loose item with unknown id `{}`", record.stack.item);
            return;
        };
        if record.stack.count == 0 || record.despawn_at <= self.now() {
            return;
        }
        let max = items.get(item).max_stack;
        let stack = ItemStack::new(item, record.stack.count.min(max));
        let pos = DVec3::from_array(record.pos);
        let vel = DVec3::from_array(record.vel);
        if !pos.is_finite() || !vel.is_finite() {
            return;
        }
        let pos = DVec3::new(shape.wrap_x_f64(pos.x), pos.y, pos.z);
        let mut body = ItemBody::new(pos, vel);
        body.on_ground = record.on_ground;
        let state = ItemState { stack, body, pickup_at: record.pickup_at, despawn_at: record.despawn_at };
        self.spawn(|seed| Entity::Item(LooseItem::new(state, seed)));
    }

    /// The items `player` picks up at the end of their tick (in the tick under way): those
    /// that [`picks_up`] says, in order of id (already sorted by `BTreeMap`), as much as fits.
    pub(crate) fn pick_up(&mut self, player: &mut Player, content: &Content, shape: WorldShape) {
        let (now, pose) = (self.now(), player.pose());
        let (feet, height) = (pose.feet, pose.body.height());
        let reachable: Vec<EntityId> = self
            .items()
            .filter(|(_, item)| picks_up(shape, feet, height, &item.state, now))
            .map(|(id, _)| id)
            .collect();
        for id in reachable {
            let Some(Entity::Item(item)) = self.get_mut(id) else { continue };
            match player.give(item.state.stack, &content.items) {
                Some(rest) => item.state.stack = rest,
                None => self.remove(id),
            }
        }
    }
}

/// Whether a player whose feet are at `feet`, with a body `height` tall, picks up `item` (if
/// there is room for it) at the end of a tick of theirs played in server tick `now`: whether it
/// can be picked up yet, and is within reach of their box.
pub(crate) fn picks_up(shape: WorldShape, feet: DVec3, height: f64, item: &ItemState, now: u64) -> bool {
    let (min, max) = pickup_reach(height);
    let pos = item.body.pos;
    let d = DVec3::new(shape.delta_x_f64(feet.x, pos.x), pos.y - feet.y, pos.z - feet.z);
    item.pickup_at <= now && d.cmpge(min).all() && d.cmple(max).all()
}

/// Where (relative to their feet) a player with a body `height` tall reaches items to pick
/// up: the corners of a box.
pub(crate) fn pickup_reach(height: f64) -> (DVec3, DVec3) {
    let horizontal = PLAYER_HALF_WIDTH + PICKUP_REACH_HORIZONTAL;
    let min = DVec3::new(-horizontal, -horizontal, -PICKUP_REACH_VERTICAL);
    (min, DVec3::new(horizontal, horizontal, height + PICKUP_REACH_VERTICAL))
}
