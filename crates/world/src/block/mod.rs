//! Block definitions and the block registry.
//!
//! A *block type* (e.g. `log`) has zero or more properties (e.g. `axis`). Every combination of
//! property values is a *block state*, identified at runtime by a dense [`BlockState`] id.
//! Runtime ids are assigned at startup and must never be persisted; use [`BlockRegistry::state_name`]
//! and [`BlockRegistry::parse_state`] for anything that leaves the process.
//!
//! - [`def`]: block definitions as written in content files.
//! - [`registry`]: the runtime registry built from them.

mod def;
mod registry;

/// Light levels are tracked in steps of 1/`LIGHT_STEPS`, so that blocks can absorb fractions of a
/// level (water).
pub const LIGHT_STEPS: u8 = 16;

pub use def::{BlockDef, BlockShape, BlockTextures, Drops, RenderLayer, ToolKind};
pub use registry::{BlockRegistry, BlockRegistryError, BlockType};

/// Runtime id of a block state. `BlockState::AIR` is always 0. Never persist it; it may go over
/// the network, between games that checked they have the same content.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[repr(transparent)]
pub struct BlockState(u16);

impl BlockState {
    pub const AIR: BlockState = BlockState(0);

    #[inline]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Reconstructs a state from a raw id obtained from [`BlockState::raw`] in this process.
    #[inline]
    pub const fn from_raw(raw: u16) -> Self {
        BlockState(raw)
    }

    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Runtime id of a block type.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockTypeId(u16);

impl BlockTypeId {
    pub const AIR: BlockTypeId = BlockTypeId(0);
    pub const MISSING: BlockTypeId = BlockTypeId(1);

    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}
