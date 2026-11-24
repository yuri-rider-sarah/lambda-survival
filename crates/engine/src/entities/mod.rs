//! Entities: things in the world that move or act by themselves, each known by an id for as
//! long as it exists. For now loose items (`item`); mobs later.
//!
//! Every kind of entity has a **state** ([`EntityState`]): what the server sends clients, and
//! what a client's prediction is checked against. It holds all of the entity that its
//! simulation depends on, so a client can predict it exactly from the state, with the same code
//! (`Entity::step`, deterministic). Times in it are server ticks rather than countdowns, so an
//! entity at rest keeps the same state. (A kind whose simulation needs what clients can't have
//! will split its simulation into what clients predict and what only the server does.)
//!
//! Entities run on the server's ticks: [`Entities::now`] is the tick under way (on a client,
//! the server tick its present corresponds to). What happens now (actions spawning entities,
//! players picking items up at the end of their tick) happens in it, and [`Entities::step`]
//! ends it.
//!
//! A new kind adds a variant to [`Entity`] and [`EntityState`] and its module; the server's
//! sending, the client's prediction and correction, and spawning by predicted actions work for
//! it unchanged.

mod item;

pub use item::{ItemState, LooseItem};
pub(crate) use item::{picks_up, pickup_reach};

use crate::world::World;
use lambda_world::{ChunkPos, Content};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// Identifies an entity for as long as it exists.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntityId(pub u64);

pub enum Entity {
    Item(LooseItem),
}

/// What the server tells clients about an entity (see the module documentation).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EntityState {
    Item(ItemState),
}

impl Entity {
    /// A new entity in state `state`, looking as `seed` says.
    fn new(state: EntityState, seed: u64) -> Self {
        match state {
            EntityState::Item(state) => Self::Item(LooseItem::new(state, seed)),
        }
    }

    pub fn state(&self) -> EntityState {
        match self {
            Self::Item(item) => EntityState::Item(item.state()),
        }
    }

    /// Varies how it looks (e.g. where its animation starts), so entities together don't look
    /// alike. Fixed when the entity first appears in an engine, and kept if its id changes.
    pub fn seed(&self) -> u64 {
        match self {
            Self::Item(item) => item.seed(),
        }
    }

    /// The column it is in.
    pub fn chunk(&self) -> ChunkPos {
        match self {
            Self::Item(item) => item.chunk(),
        }
    }

    pub fn as_item(&self) -> Option<&LooseItem> {
        match self {
            Self::Item(item) => Some(item),
        }
    }

    /// Takes on state `state` from the server, keeping its look.
    fn set_state(&mut self, state: EntityState) {
        *self = Self::new(state, self.seed());
    }

    /// Simulates it through tick `tick`. Returns whether it is still there.
    fn step(&mut self, world: &World, content: &Content, tick: u64) -> bool {
        match self {
            Self::Item(item) => item.step(world, content, tick),
        }
    }
}

/// The entities in an engine.
pub struct Entities {
    entities: FxHashMap<EntityId, Entity>,
    next_id: u64,
    /// The server tick under way.
    now: u64,
}

impl Entities {
    /// No entities yet, with tick `now` under way. Entities spawned here get ids from `first`
    /// up (so a predicting engine's provisional ones don't clash with the server's).
    pub(crate) fn new(first: u64, now: u64) -> Self {
        Self { entities: FxHashMap::default(), next_id: first, now }
    }

    /// The server tick under way: what happens now happens in it.
    pub fn now(&self) -> u64 {
        self.now
    }

    pub fn iter(&self) -> impl Iterator<Item = (EntityId, &Entity)> {
        self.entities.iter().map(|(&id, entity)| (id, entity))
    }

    /// The loose items.
    pub fn items(&self) -> impl Iterator<Item = (EntityId, &LooseItem)> {
        self.iter().filter_map(|(id, entity)| Some((id, entity.as_item()?)))
    }

    pub fn get(&self, id: EntityId) -> Option<&Entity> {
        self.entities.get(&id)
    }

    fn get_mut(&mut self, id: EntityId) -> Option<&mut Entity> {
        self.entities.get_mut(&id)
    }

    pub(crate) fn len(&self) -> usize {
        self.entities.len()
    }

    /// The id the next spawned entity gets. Ids are handed out in order, so the entities
    /// spawned by something are those with ids from `next_id()` before it up to `next_id()`
    /// after it.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// Spawns the entity `make` makes from its seed.
    fn spawn(&mut self, make: impl FnOnce(u64) -> Entity) {
        let id = EntityId(self.next_id);
        self.next_id += 1;
        self.entities.insert(id, make(id.0));
    }

    /// Sets an entity's state as the server sent it: a new entity, or one changed (keeping its
    /// look).
    pub(crate) fn set_state(&mut self, id: EntityId, state: EntityState) {
        match self.entities.get_mut(&id) {
            Some(entity) => entity.set_state(state),
            None => {
                self.entities.insert(id, Entity::new(state, id.0));
            }
        }
    }

    /// Gives an entity another id (keeping everything else, its seed included).
    pub(crate) fn rename(&mut self, from: EntityId, to: EntityId) {
        if let Some(entity) = self.entities.remove(&from) {
            self.entities.insert(to, entity);
        }
    }

    pub(crate) fn remove(&mut self, id: EntityId) {
        self.entities.remove(&id);
    }

    /// Ends the tick under way: every entity is simulated through it.
    pub(crate) fn step(&mut self, world: &World, content: &Content) {
        let tick = self.now;
        self.entities.retain(|_, entity| entity.step(world, content, tick));
        self.now += 1;
    }

    /// Simulates one entity through tick `tick` (a client bringing the server's state of it
    /// up to the present).
    pub(crate) fn step_one(&mut self, id: EntityId, world: &World, content: &Content, tick: u64) {
        if let Some(entity) = self.entities.get_mut(&id)
            && !entity.step(world, content, tick)
        {
            self.entities.remove(&id);
        }
    }
}
