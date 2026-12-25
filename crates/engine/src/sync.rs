//! Types and constants shared between the server's [`Host`](../../lambda_net/host/struct.Host.html)
//! and a client's [`Replica`](crate::Replica).
//!
//! Keeping these here (rather than inside the client-only [`replica`](crate::replica) module)
//! lets the network crate share the exact update payload and constants with the engine without
//! duplicating DTO fields or pulling save-file types onto the wire.

use crate::entities::{EntityId, EntityState};
use crate::inventory::{COLUMNS, Inventory, SLOT_COUNT};
use crate::player::{Appearance, PlayerId, PlayerState};
use lambda_world::{BlockPos, BlockRegistry, BlockState, ChunkPos, ItemRegistry, ItemStack};
use serde::{Deserialize, Serialize};

/// Ticks between the server's reports of an entity's state while it changes (10 Hz). Clients
/// predict it in between; entities are spread over these ticks by id.
pub const ENTITY_INTERVAL: u64 = 6;

/// Most ticks of a player's history kept on the client for reconciliation, and most ticks
/// queued on the server for playback (10 s at 60 Hz).
pub const MAX_HISTORY_TICKS: usize = 600;

/// How many server ticks the next input waits before playback resumes after a pause.
pub const PLAYBACK_MARGIN: u64 = 2;

/// Provisional entities (spawned by a client's unconfirmed actions) take ids from here up,
/// clear of the server's id space.
pub const PROVISIONAL_ENTITY_IDS: u64 = 1 << 63;

/// Whether the server's update for `tick` reports entity `id`'s state (when it changed since
/// last sent; newly visible entities are always sent). Both sides must agree on this.
pub fn state_due(id: EntityId, tick: u64) -> bool {
    ((tick % ENTITY_INTERVAL) + (id.0 % ENTITY_INTERVAL)).is_multiple_of(ENTITY_INTERVAL)
}

/// Runtime snapshot of a player sent in `Welcome` when they join a server.
///
/// Uses runtime [`ItemId`](lambda_world::ItemId)s (verified by the content fingerprint in the
/// handshake) rather than save-file names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WelcomePlayer {
    pub state: PlayerState,
    pub yaw: f32,
    pub pitch: f32,
    pub inventory: Inventory,
}

impl WelcomePlayer {
    /// Whether every field is finite and every item stack is registered and within its stack limit.
    pub fn is_valid(&self, items: &ItemRegistry) -> bool {
        self.state.is_finite() && self.yaw.is_finite() && self.pitch.is_finite() && self.inventory.is_valid(items)
    }
}

/// Changed parts of a player's inventory since the previous update.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryDelta {
    /// Changed inventory slots: `(slot_index, new_contents)`.
    pub slots: Vec<(u8, Option<ItemStack>)>,
    /// New selected hotbar slot, if it changed (`Some(None)` = empty hand).
    pub selected: Option<Option<u8>>,
    /// New cursor stack, if it changed (`Some(None)` = empty cursor).
    pub cursor: Option<Option<ItemStack>>,
}

impl InventoryDelta {
    /// Computes the minimal delta from `previous` to `current`, or `None` if identical.
    pub fn diff(previous: &Inventory, current: &Inventory) -> Option<Self> {
        let mut slots = Vec::new();
        for i in 0..SLOT_COUNT {
            let cur = current.slot(i);
            if previous.slot(i) != cur {
                slots.push((i as u8, cur));
            }
        }
        let selected = (previous.selected() != current.selected()).then_some(current.selected());
        let cursor = (previous.cursor() != current.cursor()).then_some(current.cursor());
        if slots.is_empty() && selected.is_none() && cursor.is_none() {
            None
        } else {
            Some(Self { slots, selected, cursor })
        }
    }

    /// A full delta representing `inventory` (every slot, selected hotbar slot, and cursor).
    pub fn full(inventory: &Inventory) -> Self {
        let slots = (0..SLOT_COUNT).map(|i| (i as u8, inventory.slot(i))).collect();
        Self { slots, selected: Some(inventory.selected()), cursor: Some(inventory.cursor()) }
    }

    /// Whether every slot index, hotbar selection, and stack is valid for `items`.
    pub fn is_valid(&self, items: &ItemRegistry) -> bool {
        self.slots.iter().all(|&(slot, stack)| (slot as usize) < SLOT_COUNT && stack.is_none_or(|s| s.is_valid(items)))
            && self.selected.is_none_or(|sel| sel.is_none_or(|s| (s as usize) < COLUMNS))
            && self.cursor.is_none_or(|cur| cur.is_none_or(|s| s.is_valid(items)))
    }

    /// Applies this delta to `inventory`.
    pub fn apply(&self, inventory: &mut Inventory) {
        for &(slot, stack) in &self.slots {
            inventory.set_slot(slot as usize, stack);
        }
        if let Some(selected) = self.selected {
            inventory.set_selected(selected);
        }
        if let Some(cursor) = self.cursor {
            inventory.set_cursor(cursor);
        }
    }
}

/// A change to an entity, as the server reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EntityChange {
    /// An entity's state at the end of the update's tick: when it enters the view (or
    /// appears), and on the entity's ticks ([`state_due`]) if it changed since last sent.
    /// `cause` is the local player's action that spawned it, if it is new and one did.
    State { id: EntityId, state: EntityState, cause: Option<u32> },
    /// An entity left the view (or was picked up, or despawned, or died).
    Removed(EntityId),
}

impl EntityChange {
    /// Whether this change uses a non-provisional entity id and a valid state.
    pub fn is_valid(&self, items: &ItemRegistry) -> bool {
        match self {
            EntityChange::State { id, state, .. } => id.0 < PROVISIONAL_ENTITY_IDS && state.is_valid(items),
            EntityChange::Removed(id) => id.0 < PROVISIONAL_ENTITY_IDS,
        }
    }
}

/// How far the server has played back the local player, as of an update.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Played {
    /// The last tick of the client's clock played back.
    pub tick: u64,
    /// The server tick it was played at.
    pub at: u64,
    /// How many ticks its controls waited at the server before being played (from the server
    /// tick they arrived at).
    pub wait: u64,
    /// The player's state after that tick (including any change the server made since, such as
    /// a teleport), or `None` if it is the same as last sent.
    pub state: Option<PlayerState>,
}

impl Played {
    pub fn is_valid(&self) -> bool {
        self.state.is_none_or(|s| s.is_finite())
    }
}

/// A change to another player, as the server reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlayerChange {
    /// Another player came into view (or joined).
    Entered { id: PlayerId, name: String },
    /// How a player in view looks now (as of the update's tick).
    Seen { id: PlayerId, appearance: Appearance },
    /// A player left the view (or the game).
    Left(PlayerId),
}

impl PlayerChange {
    pub fn is_valid(&self, items: &ItemRegistry, blocks: &BlockRegistry) -> bool {
        match self {
            PlayerChange::Entered { name, .. } => !name.is_empty() && name.len() <= 64,
            PlayerChange::Seen { appearance, .. } => appearance.is_valid(items, blocks),
            PlayerChange::Left(_) => true,
        }
    }
}

/// What changed in a client's view during one server tick, as of the end of that tick.
///
/// Generic over the column representation `C` (`Vec<u8>` or `()` on the wire, `Arc<ChunkColumn>`
/// inside [`Replica`](crate::Replica)) so the network protocol and replica share one type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TickUpdate<C> {
    /// The server tick it is about. Everything in it happened in that tick (the client's ticks
    /// played back, its actions processed), and states are as of the tick's end.
    pub tick: u64,
    /// The local player's actions up to this one are included (processed by the server, in
    /// this tick if not in an earlier update).
    pub acknowledged: u32,
    /// Included actions the server refused.
    pub rejected: Vec<u32>,
    /// Columns entering the view (when carried inline).
    pub columns: Vec<C>,
    /// Columns leaving the view.
    pub unloaded: Vec<ChunkPos>,
    /// Block changes in the view, in order.
    pub blocks: Vec<(BlockPos, BlockState)>,
    /// Changes to the player's inventory, if any.
    pub inventory: Option<InventoryDelta>,
    pub entities: Vec<EntityChange>,
    /// How far the server has played back the local player, and their state there; `None` if
    /// unchanged since the last update.
    pub played: Option<Played>,
    /// Other players in view, in order.
    pub players: Vec<PlayerChange>,
}

impl<C> Default for TickUpdate<C> {
    fn default() -> Self {
        Self {
            tick: 0,
            acknowledged: 0,
            rejected: Vec::new(),
            columns: Vec::new(),
            unloaded: Vec::new(),
            blocks: Vec::new(),
            inventory: None,
            entities: Vec::new(),
            played: None,
            players: Vec::new(),
        }
    }
}
