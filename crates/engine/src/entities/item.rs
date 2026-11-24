//! Loose items in the world: thrown by players, or dropped at their feet when something doesn't
//! fit in their inventory. They fall and slide ([`step_item`]), are picked up by players who
//! walk over them, and despawn after a while. Clients predict their motion; picking up and
//! despawning are the server's.
//!
//! Loose items aren't saved yet: they are lost when the engine stops.

use super::{Entities, Entity};
use crate::physics::{BlockSource, ItemBody, PLAYER_HALF_WIDTH, step_item};
use crate::player::{Player, Pose};
use crate::world::World;
use glam::DVec3;
use lambda_world::ItemStack;
use lambda_world::coords::CHUNK_SHIFT;
use lambda_world::time::{TICK_DURATION, ticks};
use lambda_world::{BlockPos, BlockRegistry, ChunkPos, Content, WorldShape};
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
    pub stack: ItemStack,
    /// X is kept canonical.
    body: ItemBody,
    /// Ticks since it appeared (on the server).
    age: u64,
    /// Ticks left before it can be picked up (on the server).
    pickup_delay: u64,
    /// See [`Entity::seed`](super::Entity::seed).
    seed: u64,
}

/// What clients are told about a loose item.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemState {
    pub stack: ItemStack,
    pub body: ItemBody,
}

impl LooseItem {
    /// An item that can be picked up `pickup_delay` ticks from now.
    fn spawned(state: ItemState, pickup_delay: u64, seed: u64) -> Self {
        Self { stack: state.stack, body: state.body, age: 0, pickup_delay, seed }
    }

    /// An item in the state the server sent.
    pub(super) fn new(state: ItemState, seed: u64) -> Self {
        Self::spawned(state, 0, seed)
    }

    pub(super) fn state(&self) -> ItemState {
        ItemState { stack: self.stack, body: self.body }
    }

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

impl Entities {
    /// Throws a stack from a player's hands in the direction they look.
    pub(crate) fn throw_item(&mut self, shape: WorldShape, stack: ItemStack, pose: &Pose) {
        let start = pose.eye - DVec3::Z * THROW_HEIGHT_BELOW_EYES;
        let velocity = pose.look() * THROW_SPEED + DVec3::Z * THROW_LIFT;
        self.spawn_item(shape, stack, start, velocity);
    }

    /// Drops a stack that doesn't fit in a player's inventory: it doesn't fly anywhere, but lands
    /// on the player's level, above the middle of the block they stand on (the one under their
    /// box nearest their feet), or of the block they are in if nothing is under them.
    pub(crate) fn drop_item_at_feet(&mut self, world: &World, blocks: &BlockRegistry, stack: ItemStack, pose: &Pose) {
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
        self.spawn_item(world.shape(), stack, start, DVec3::ZERO);
    }

    fn spawn_item(&mut self, shape: WorldShape, stack: ItemStack, pos: DVec3, vel: DVec3) {
        let pos = DVec3::new(shape.wrap_x_f64(pos.x), pos.y, pos.z);
        let state = ItemState { stack, body: ItemBody::new(pos, vel) };
        self.spawn(|seed| Entity::Item(LooseItem::spawned(state, PICKUP_DELAY, seed)));
    }
}

impl LooseItem {
    /// One tick on the server: moves, lets players pick it up, and ages. Returns whether it is
    /// still there.
    pub(super) fn tick(&mut self, world: &World, content: &Content, players: &mut [Player]) -> bool {
        let shape = world.shape();
        self.age += 1;
        self.pickup_delay = self.pickup_delay.saturating_sub(1);
        self.step(world, content);
        if self.pickup_delay == 0 {
            for player in players.iter_mut().filter(|p| can_pick_up(shape, &p.pose(), self.body.pos)) {
                match player.give(self.stack, &content.items) {
                    Some(rest) => self.stack = rest,
                    None => return false,
                }
            }
        }
        self.age < ITEM_LIFETIME
    }

    /// Moves the item one tick, if its column is loaded (what clients predict).
    pub(super) fn step(&mut self, world: &World, content: &Content) {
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
