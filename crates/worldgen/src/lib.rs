//! World generation (design doc §7).
//!
//! A world is generated in two stages: the [`planet`] simulation, run once when the world is
//! created and stored with it, and chunk generation ([`Generator`]), which turns the planet's
//! data into blocks as chunks are first needed. A column is a pure function of the seed, the
//! world shape, the planet and its position, independent of generation order.
//!
//! Worlds are upgraded by regenerating their columns and keeping the players' blocks
//! ([`WorldGenerator::regenerate`]); the engine runs it.
//!
//! - [`planet`]: the planet's data, its simulation and its stored format.
//! - `generator`: chunk generation from the planet; `terrain`, `caves` and `feature` are its passes.
//! - `rock`: the crust's rock, worked out from its history.
//! - `rng`, `noise`: independent random streams and noise that wraps around the world.
//! - `hills`: a cheap generator for tests.

mod caves;
mod feature;
mod generator;
mod hills;
mod math;
mod model;
mod noise;
pub mod planet;
mod rng;
mod rock;
mod terrain;

#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod reports;

pub use caves::Cave;
pub use generator::{DEPOSITS, Generator, GeneratorError, Surface, Surfaces};
pub use hills::Hills;
pub use model::Water;
pub use terrain::{Exposure, Exposures};

use lambda_world::{BlockPos, BlockState, ChunkColumn, ChunkPos, WorldShape};

/// Version of the generator's output. Bump it for any change to what it generates; a world
/// from an older (compatible) version is upgraded when it is opened. Golden tests
/// (`golden.ron`) fail until it is bumped.
pub const GENERATOR_VERSION: u32 = 17;

/// The oldest generator version whose worlds can be upgraded to this one. A change to the
/// planet simulation, or one to the terrain that would move the ground under players' builds,
/// sets it to the new [`GENERATOR_VERSION`]: older worlds are then refused. A minor terrain
/// change (a few blocks where nobody is likely to have built) can be declared upgradable in
/// `golden.ron` instead. (Golden tests check this too.)
pub const OLDEST_COMPATIBLE: u32 = 17;

/// Parameters shared by all of a world's generation.
#[derive(Copy, Clone, Debug)]
pub struct GenParams {
    pub seed: u64,
    pub shape: WorldShape,
}

pub trait WorldGenerator: Send + Sync {
    /// Version of the output, recorded in each column made (see [`GENERATOR_VERSION`]).
    fn version(&self) -> u32;

    /// Generates a column from scratch. `pos` must be canonical and inside the world.
    fn generate(&self, pos: ChunkPos) -> ChunkColumn;

    /// Generates a column as a world upgrade makes it: as [`generate`](Self::generate) does,
    /// except that features are placed only where they also fit the blocks players left
    /// (a tree doesn't grow where the ground was dug out or something was built). The caller
    /// then keeps the players' blocks of the old column.
    fn regenerate(&self, pos: ChunkPos, player: &dyn PlayerBlocks) -> ChunkColumn;

    /// Where new players appear: the block their feet are in.
    fn spawn_point(&self) -> BlockPos;
}

/// The blocks players changed, across the world, as seen by a world upgrade.
pub trait PlayerBlocks: Sync {
    /// The block players left at `p` (canonical), if they changed it.
    fn get(&self, p: BlockPos) -> Option<BlockState>;
}

/// No blocks changed by players: fresh generation.
pub struct NoPlayerBlocks;

impl PlayerBlocks for NoPlayerBlocks {
    fn get(&self, _: BlockPos) -> Option<BlockState> {
        None
    }
}
