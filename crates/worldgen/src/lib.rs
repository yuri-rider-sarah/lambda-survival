//! World generation.
//!
//! A generator is a sequence of versioned passes (see `docs/design.md` §7). Every pass must be a
//! pure function of seed, world shape and chunk position, independent of generation order.

mod dev;

use lambda_world::{ChunkColumn, ChunkPos, Content, WorldShape};

/// Identity and version of a generation pass, recorded in each generated column.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PassInfo {
    pub id: &'static str,
    pub version: u32,
}

/// Parameters shared by all passes of a world.
#[derive(Copy, Clone, Debug)]
pub struct GenParams {
    pub seed: u64,
    pub shape: WorldShape,
}

pub trait WorldGenerator: Send + Sync {
    /// Stable id, stored in the world metadata.
    fn id(&self) -> &'static str;

    /// Passes this generator applies, in order.
    fn passes(&self) -> &[PassInfo];

    /// Generates a column from scratch. `pos` must be canonical and inside the world.
    /// The returned column's generation record lists every pass in [`passes`](Self::passes).
    fn generate(&self, pos: ChunkPos) -> ChunkColumn;
}

#[derive(Debug, thiserror::Error)]
#[error("unknown world generator `{0}`")]
pub struct UnknownGenerator(pub String);

/// Instantiates the generator with the given id.
pub fn create(id: &str, params: GenParams, content: &Content) -> Result<Box<dyn WorldGenerator>, UnknownGenerator> {
    match id {
        dev::ID => Ok(Box::new(dev::DevGenerator::new(params, content))),
        _ => Err(UnknownGenerator(id.to_owned())),
    }
}

/// Id of the generator used for new worlds.
pub const DEFAULT_GENERATOR: &str = dev::ID;
