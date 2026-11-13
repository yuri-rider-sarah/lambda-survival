//! World metadata (`world.ron`).

use crate::SaveError;
use lambda_world::WorldShape;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Current world format version. Bump (and add a migration in [`WorldMeta::read`]) whenever
/// the layout of the world directory or of this struct changes incompatibly.
pub const WORLD_FORMAT_VERSION: u32 = 1;

/// Per-world settings and global state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldMeta {
    pub format_version: u32,
    pub name: String,
    pub seed: u64,
    pub shape: WorldShape,
    /// Id of the world generator that created this world.
    pub generator: String,
    /// Game time since world creation, in ticks (see `lambda_world::time`).
    #[serde(default)]
    pub game_time: u64,
}

impl WorldMeta {
    pub fn new(name: impl Into<String>, seed: u64, shape: WorldShape, generator: impl Into<String>) -> Self {
        Self {
            format_version: WORLD_FORMAT_VERSION,
            name: name.into(),
            seed,
            shape,
            generator: generator.into(),
            game_time: 0,
        }
    }

    pub(crate) fn read(path: &Path) -> Result<Self, SaveError> {
        let text = std::fs::read_to_string(path)?;
        let meta: WorldMeta = ron::from_str(&text).map_err(|e| SaveError::Meta(format!("{}: {e}", path.display())))?;
        match meta.format_version {
            WORLD_FORMAT_VERSION => Ok(meta),
            v => Err(SaveError::UnsupportedVersion { what: "world format", version: v }),
        }
    }

    /// Writes atomically (temp file + rename).
    pub(crate) fn write(&self, path: &Path) -> Result<(), SaveError> {
        let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|e| SaveError::Meta(e.to_string()))?;
        let tmp = path.with_extension("ron.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}
