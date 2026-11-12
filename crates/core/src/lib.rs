//! Core data types and rules shared by every part of the game: coordinates and world shape, block
//! and item registries, content loading, chunk storage, inventories, physics and the rules for
//! breaking and placing blocks.

pub mod block;
pub mod chunk;
pub mod content;
pub mod coords;
pub mod interaction;
pub mod inventory;
pub mod item;
pub mod names;
pub mod physics;
pub mod raycast;
pub mod time;

pub use block::{BlockRegistry, BlockState, BlockTypeId};
pub use chunk::{ChunkColumn, Section};
pub use content::Content;
pub use coords::{BlockPos, ChunkPos, Face, LocalPos, WorldShape};
pub use item::{ItemId, ItemRegistry};
