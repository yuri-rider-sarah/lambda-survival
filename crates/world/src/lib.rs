//! The world's data model, shared by every part of the game: coordinates and world shape, block
//! and item registries, content loading, chunk storage and time units. The rules that act on it
//! live in `lambda_engine`.

pub mod block;
pub mod chunk;
pub mod content;
pub mod coords;
pub mod item;
pub mod names;
pub mod time;

pub use block::{BlockRegistry, BlockState, BlockTypeId};
pub use chunk::{ChunkColumn, Section};
pub use content::Content;
pub use coords::{BlockPos, ChunkPos, Face, LocalPos, SectionPos, WorldShape};
pub use item::{ItemId, ItemRegistry, ItemStack};
