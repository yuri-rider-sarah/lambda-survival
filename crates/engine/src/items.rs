//! Loose items in the world: thrown by players, or dropped at their feet when something doesn't
//! fit in their inventory. They fall and slide ([`step_item`]), are picked up by players who
//! walk over them, and despawn after a while.
//!
//! Loose items aren't saved yet: they are lost when the engine stops.

use crate::physics::{BlockSource, ItemBody, PLAYER_HALF_WIDTH, step_item};
use crate::player::{Player, Pose};
use crate::world::World;
use glam::DVec3;
use lambda_world::ItemStack;
use lambda_world::coords::CHUNK_SHIFT;
use lambda_world::time::{TICK_DURATION, ticks};
use lambda_world::{BlockPos, BlockRegistry, ChunkPos, Content, WorldShape};
use rustc_hash::FxHashMap;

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

/// Identifies an entity (for now, a loose item) for as long as it exists.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct EntityId(pub u64);

pub struct LooseItem {
    pub stack: ItemStack,
    /// X is kept canonical.
    pub(crate) body: ItemBody,
    /// Ticks since it appeared.
    age: u64,
    /// Ticks left before it can be picked up.
    pickup_delay: u64,
    /// Varies how it looks (e.g. where its animation starts), so items lying together don't
    /// look alike. Fixed when the item first appears in this engine, and kept if its id
    /// changes.
    seed: u64,
}

impl LooseItem {
    /// Bottom centre of the item's box. X is canonical.
    pub fn pos(&self) -> DVec3 {
        self.body.pos
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Where it is and how it moves.
    pub fn body(&self) -> ItemBody {
        self.body
    }

    /// The column the item is in.
    pub fn chunk(&self) -> ChunkPos {
        let p = self.body.pos;
        ChunkPos::new((p.x.floor() as i32) >> CHUNK_SHIFT, (p.y.floor() as i32) >> CHUNK_SHIFT)
    }
}

#[derive(Default)]
pub struct LooseItems {
    items: FxHashMap<EntityId, LooseItem>,
    next_id: u64,
}

impl LooseItems {
    pub fn iter(&self) -> impl Iterator<Item = (EntityId, &LooseItem)> {
        self.items.iter().map(|(&id, item)| (id, item))
    }

    pub fn get(&self, id: EntityId) -> Option<&LooseItem> {
        self.items.get(&id)
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// Items spawned here get ids from `first` up (so a predicting engine's provisional items
    /// don't clash with the server's).
    pub(crate) fn with_ids_from(first: u64) -> Self {
        Self { items: FxHashMap::default(), next_id: first }
    }

    /// The id the next spawned item gets. Ids are handed out in order, so the items spawned by
    /// something are those with ids from `next_id()` before it up to `next_id()` after it.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// Adds or replaces an item spawned elsewhere (by the server).
    pub(crate) fn insert(&mut self, id: EntityId, stack: ItemStack, body: ItemBody) {
        let item = LooseItem { stack, body, age: 0, pickup_delay: 0, seed: id.0 };
        self.items.insert(id, item);
    }

    /// Updates an item's motion (from the server). Returns the item, if it exists.
    pub(crate) fn get_mut(&mut self, id: EntityId) -> Option<&mut LooseItem> {
        self.items.get_mut(&id)
    }

    /// Gives an item another id (keeping everything else, its seed included).
    pub(crate) fn rename(&mut self, from: EntityId, to: EntityId) {
        if let Some(item) = self.items.remove(&from) {
            self.items.insert(to, item);
        }
    }

    pub(crate) fn remove(&mut self, id: EntityId) {
        self.items.remove(&id);
    }

    /// Throws a stack from a player's hands in the direction they look.
    pub(crate) fn throw(&mut self, shape: WorldShape, stack: ItemStack, pose: &Pose) {
        let start = pose.eye - DVec3::Z * THROW_HEIGHT_BELOW_EYES;
        let velocity = pose.look() * THROW_SPEED + DVec3::Z * THROW_LIFT;
        self.spawn(shape, stack, start, velocity, PICKUP_DELAY);
    }

    /// Drops a stack that doesn't fit in a player's inventory: it doesn't fly anywhere, but lands
    /// on the player's level, above the middle of the block they stand on (the one under their
    /// box nearest their feet), or of the block they are in if nothing is under them.
    pub(crate) fn drop_at_feet(&mut self, world: &World, blocks: &BlockRegistry, stack: ItemStack, pose: &Pose) {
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
        self.spawn(world.shape(), stack, start, DVec3::ZERO, PICKUP_DELAY);
    }

    fn spawn(&mut self, shape: WorldShape, stack: ItemStack, pos: DVec3, vel: DVec3, pickup_delay: u64) {
        let id = EntityId(self.next_id);
        self.next_id += 1;
        let pos = DVec3::new(shape.wrap_x_f64(pos.x), pos.y, pos.z);
        let item = LooseItem { stack, body: ItemBody::new(pos, vel), age: 0, pickup_delay, seed: id.0 };
        self.items.insert(id, item);
    }

    /// Moves items in loaded columns, lets players pick them up and despawns old ones.
    pub(crate) fn tick(&mut self, world: &World, content: &Content, players: &mut [Player]) {
        let shape = world.shape();
        self.items.retain(|_, item| {
            item.age += 1;
            item.pickup_delay = item.pickup_delay.saturating_sub(1);
            item.step(world, content);
            if item.pickup_delay == 0 {
                for player in players.iter_mut().filter(|p| can_pick_up(shape, &p.pose(), item.body.pos)) {
                    match player.give(item.stack, &content.items) {
                        Some(rest) => item.stack = rest,
                        None => return false,
                    }
                }
            }
            item.age < ITEM_LIFETIME
        });
    }

    /// Only moves items (a predicting engine leaves pickups and despawning to the server).
    pub(crate) fn tick_motion(&mut self, world: &World, content: &Content) {
        for item in self.items.values_mut() {
            item.step(world, content);
        }
    }
}

impl LooseItem {
    /// Moves the item one tick, if its column is loaded.
    pub(crate) fn step(&mut self, world: &World, content: &Content) {
        if world.is_loaded(self.chunk()) {
            step_item(&mut self.body, TICK_DURATION.as_secs_f64(), world, &content.blocks);
            self.body.pos.x = world.shape().wrap_x_f64(self.body.pos.x);
        }
    }
}

/// Whether a player is close enough to an item at `pos` to pick it up.
fn can_pick_up(shape: WorldShape, pose: &Pose, pos: DVec3) -> bool {
    let reach = PLAYER_HALF_WIDTH + PICKUP_REACH_HORIZONTAL;
    let dx = shape.delta_x_f64(pose.feet.x, pos.x);
    let dy = pos.y - pose.feet.y;
    let bottom = pose.feet.z - PICKUP_REACH_VERTICAL;
    let top = pose.feet.z + pose.body.height() + PICKUP_REACH_VERTICAL;
    dx.abs() <= reach && dy.abs() <= reach && (bottom..=top).contains(&pos.z)
}
