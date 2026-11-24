//! Entities: things in the world that move or act by themselves, each known by an id for as
//! long as it exists. For now loose items (`item`); mobs later.
//!
//! Every kind of entity has a **state** ([`EntityState`]): what the server sends clients, and
//! what a client's prediction is checked against. It holds all a client needs to predict the
//! entity and draw it, and nothing it doesn't (an item's age, which only the server uses to
//! despawn it, stays out). Each kind says what a client predicts of it
//! ([`Entity::predict`], deterministic, so the client and server agree exactly) and what the
//! server simulates ([`Entity::tick`]).
//!
//! A new kind adds a variant to [`Entity`] and [`EntityState`] and its module; the server's
//! sending, the client's prediction and correction, and spawning by predicted actions work for
//! it unchanged.

mod item;

pub use item::{ItemState, LooseItem};

use crate::player::Player;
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

    /// One tick of what a client predicts of it.
    fn predict(&mut self, world: &World, content: &Content) {
        match self {
            Self::Item(item) => item.step(world, content),
        }
    }

    /// One tick on the server. Returns whether it is still there.
    fn tick(&mut self, world: &World, content: &Content, players: &mut [Player]) -> bool {
        match self {
            Self::Item(item) => item.tick(world, content, players),
        }
    }
}

/// The entities in an engine.
#[derive(Default)]
pub struct Entities {
    entities: FxHashMap<EntityId, Entity>,
    next_id: u64,
}

impl Entities {
    /// Entities spawned here get ids from `first` up (so a predicting engine's provisional ones
    /// don't clash with the server's).
    pub(crate) fn with_ids_from(first: u64) -> Self {
        Self { entities: FxHashMap::default(), next_id: first }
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

    /// One tick on the server: entities act, move, and go (an item picked up or despawned).
    pub(crate) fn tick(&mut self, world: &World, content: &Content, players: &mut [Player]) {
        self.entities.retain(|_, entity| entity.tick(world, content, players));
    }

    /// One tick of what a client predicts of all of them.
    pub(crate) fn predict(&mut self, world: &World, content: &Content) {
        for entity in self.entities.values_mut() {
            entity.predict(world, content);
        }
    }

    /// One tick of what a client predicts of one of them.
    pub(crate) fn predict_one(&mut self, id: EntityId, world: &World, content: &Content) {
        if let Some(entity) = self.entities.get_mut(&id) {
            entity.predict(world, content);
        }
    }
}
